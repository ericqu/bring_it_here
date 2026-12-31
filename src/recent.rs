//! Finds recent files and folders, using Spotlight and a small on-disk cache.

use crate::front::permission_holder;
use crate::settings::{Recency, Settings, expand};
use std::ffi::{CString, OsStr};
use std::os::unix::ffi::{OsStrExt, OsStringExt};
use std::path::{Component, Path, PathBuf};
use std::process::Command;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use std::{fs, io, thread};

const CACHE_LIMIT: usize = 500;
/// Folders of the home folder that macOS protects, each with a permission of its own.
const PROTECTED: [&str; 3] = ["Downloads", "Desktop", "Documents"];
/// Folders that macOS presents as a single item.
const BUNDLES: [&str; 12] = [
    "app", "bundle", "framework", "key", "logicx", "numbers", "pages", "pkg", "photoslibrary",
    "plugin", "rtfd", "xcodeproj",
];

#[derive(Clone, Debug, PartialEq)]
pub struct Item {
    pub path: PathBuf,
    pub name: String,
    pub is_dir: bool,
    /// Bytes. Zero for folders, whose size is not computed.
    pub size: u64,
    /// When the item arrived in its folder, in Unix seconds.
    pub added: i64,
    /// The date the list is ordered by, in Unix seconds.
    pub date: i64,
}

impl Item {
    pub fn read(path: PathBuf, recency: Recency) -> Option<Self> {
        let meta = fs::symlink_metadata(&path).ok()?;
        let modified = unix(meta.modified());
        let created = unix(meta.created());
        // macOS dates some files, such as those from an older Mac, as added in 1970.
        let added = date_added(&path).unwrap_or(modified).max(created);
        Some(Self {
            name: path.file_name()?.to_string_lossy().into_owned(),
            is_dir: meta.is_dir(),
            size: if meta.is_dir() { 0 } else { meta.len() },
            added,
            date: match recency {
                Recency::DateAdded => added,
                Recency::DateModified => modified,
                Recency::DateCreated => created,
            },
            path,
        })
    }

    pub fn is_bundle(&self) -> bool {
        self.is_dir && is_bundle_name(&self.path)
    }
}

fn unix(time: io::Result<SystemTime>) -> i64 {
    let since = time.ok().and_then(|time| time.duration_since(UNIX_EPOCH).ok());
    since.map_or(0, |since| since.as_secs() as i64)
}

pub fn home() -> PathBuf {
    std::env::home_dir().unwrap_or_else(|| PathBuf::from("/"))
}

/// A name as it can safely be printed. Control characters could give orders to the
/// terminal, and those that change the direction of the text could disguise a name.
pub fn shown(name: &str) -> String {
    let is_unsafe = |char: char| char.is_control() || matches!(char, '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}');
    name.replace(is_unsafe, "\u{fffd}")
}

/// `/Users/me/Documents` becomes `~/Documents`. Only for showing: see `shown`.
pub fn tilde(path: &Path) -> String {
    match path.strip_prefix(home()) {
        Ok(rest) if rest.as_os_str().is_empty() => "~".into(),
        Ok(rest) => shown(&format!("~/{}", rest.display())),
        Err(_) => shown(&path.display().to_string()),
    }
}

/// A folder as the list names it: like `tilde`, with cloud drives as Finder shows them.
pub fn place(folder: &Path) -> String {
    let in_cloud = cloud_place(folder, &library());
    in_cloud.map_or_else(|| tilde(folder), |place| shown(&place.display().to_string()))
}

fn library() -> PathBuf {
    home().join("Library")
}

/// Where Finder shows a folder of a cloud drive, all of which macOS stores in `~/Library`:
/// - `CloudStorage/OneDrive-Personal/Letters` is `OneDrive-Personal/Letters`. Google Drive,
///   Dropbox and others are there too, with a folder for each account.
/// - `Mobile Documents/com~apple~Pages/Documents/Letters` is `iCloud Drive/Pages/Letters`.
///
/// `None` for anything else, such as the data an app keeps in iCloud for itself.
fn cloud_place(folder: &Path, library: &Path) -> Option<PathBuf> {
    let mut parts = folder.strip_prefix(library).ok()?.iter();
    let mut place = PathBuf::new();
    match parts.next()?.to_str()? {
        "CloudStorage" => place.push(parts.next()?),
        "Mobile Documents" => {
            place.push("iCloud Drive");
            let owner = parts.next()?.to_str()?;
            if owner != "com~apple~CloudDocs" {
                if parts.next()? != "Documents" {
                    return None;
                }
                place.push(owner.rsplit('~').next()?);
            }
        }
        _ => return None,
    }
    place.extend(parts);
    Some(place)
}

/// Results of a search for files, as they come in.
pub enum Load {
    /// Some of the items, from one drive or a shorter period.
    Part(Vec<Item>),
    /// The protected places take long to open, probably because macOS is asking for permission.
    Asking,
    /// The end of the search.
    All(Found),
}

#[derive(Debug, Default)]
pub struct Found {
    /// Everything that was found, most recent first.
    pub items: Vec<Item>,
    /// Why the home folder could not be searched.
    pub home_problem: Option<String>,
    /// The drives that could not be searched, each with the reason.
    pub drive_problems: Vec<String>,
    /// The home folders and cloud drives that macOS does not allow to be read.
    pub refused_places: Vec<String>,
    /// The app that lacks the permission, if any does and it is known.
    pub permission_holder: Option<String>,
}

/// How long the drives may still take once the home folder is done.
const PATIENCE: Duration = Duration::from_secs(15);

/// Searches in the background: the last two days for quick results, and the whole period.
pub fn load(settings: &Settings) -> Receiver<Load> {
    let (sender, results) = mpsc::channel();
    // Nobody is listening any more if the interface has closed or searches anew.
    let part = |sender: &Sender<Load>, items| drop(sender.send(Load::Part(items)));
    let (quick, few) = (sender.clone(), Arc::new(settings.clone()));
    let all = few.clone();
    thread::spawn(move || fetch(Some(few.days.min(2)), &few, |items| part(&quick, items)));
    thread::spawn(move || {
        // Spotlight leaves out what may not be read, so macOS has to ask before the search.
        let check = || refused_places(&home(), &Exclude::new(&all.exclude));
        let refused = wait_for(check, Duration::from_millis(700), || drop(sender.send(Load::Asking)));
        let days = (!all.all_files).then_some(all.days);
        let mut found = fetch(days, &all, |items| part(&sender, items));
        if !refused.is_empty() {
            found.permission_holder = permission_holder();
        }
        found.refused_places = refused;
        if found.home_problem.is_none() {
            // Losing the cache only makes the next launch start empty.
            let _ = save_cache(&found.items);
        }
        let _ = sender.send(Load::All(found));
    });
    results
}

/// The home folders and cloud drives that macOS keeps from the app that started `bring`.
/// Opening one makes macOS ask for permission, the first time.
fn refused_places(home: &Path, exclude: &Exclude) -> Vec<String> {
    let library = home.join("Library");
    let icloud = library.join("Mobile Documents");
    let mut places: Vec<PathBuf> = PROTECTED.iter().map(|name| home.join(name)).collect();
    places.push(icloud.join("com~apple~CloudDocs"));
    let others = fs::read_dir(library.join("CloudStorage")).into_iter().flatten().flatten();
    places.extend(others.map(|drive| drive.path()));
    let is_closed = |folder: &Path| {
        let error = fs::read_dir(folder).err();
        error.is_some_and(|error| error.kind() == io::ErrorKind::PermissionDenied)
    };
    // Finder gives access to the folder of its front window alone. If that is iCloud Drive,
    // only the folder above it, with those of the apps, tells whether the rest may be read.
    let is_refused = |place: &PathBuf| is_closed(place) || (place.starts_with(&icloud) && is_closed(&icloud));
    let refused = places.iter().filter(|place| !exclude.matches(&place.join("x")) && is_refused(place));
    let name = |place: &PathBuf| cloud_place(place, &library).or_else(|| place.file_name().map(PathBuf::from));
    refused.filter_map(name).map(|name| shown(&name.display().to_string())).collect()
}

/// Does `work`, and calls `on_wait` if it takes longer than `patience`.
fn wait_for<T: Send>(work: impl FnOnce() -> T + Send, patience: Duration, on_wait: impl FnOnce()) -> T {
    thread::scope(|scope| {
        let (done, result) = mpsc::channel();
        scope.spawn(move || done.send(work()));
        let result = result.recv_timeout(patience).or_else(|_| {
            on_wait();
            result.recv()
        });
        result.expect("the work does not panic")
    })
}

/// Items from the last `days` days, or all of them. Each drive's go to `on_part` as soon as it answers.
fn fetch(days: Option<u32>, settings: &Arc<Settings>, on_part: impl FnMut(Vec<Item>)) -> Found {
    let attribute = match settings.recency {
        Recency::DateAdded => "kMDItemDateAdded",
        Recency::DateModified => "kMDItemFSContentChangeDate",
        Recency::DateCreated => "kMDItemFSCreationDate",
    };
    let query = match days {
        Some(days) => format!("{attribute} >= $time.today(-{days})"),
        None => "kMDItemContentTypeTree == \"public.item\"".into(),
    };
    let exclude = Exclude::new(&settings.exclude);
    let recency = settings.recency;
    let search = move |root: &Path| {
        let paths = spotlight(root, &query)?;
        if paths.is_empty() && !is_indexed(root) {
            return Err(io::Error::other("has no Spotlight index"));
        }
        let wanted = paths.into_iter().filter(|path| !exclude.matches(path));
        Ok(wanted.filter_map(|path| Item::read(path, recency)).collect())
    };
    gather(roots(settings.external_drives), PATIENCE, search, on_part)
}

/// Searches every root at the same time. The first one, the home folder, may take as long
/// as it needs; the others then have `patience` left, so that a drive that does not
/// answer cannot hold back the rest.
fn gather(
    roots: Vec<PathBuf>,
    patience: Duration,
    search: impl Fn(&Path) -> io::Result<Vec<Item>> + Send + Sync + 'static,
    mut on_part: impl FnMut(Vec<Item>),
) -> Found {
    let (sender, answers) = mpsc::channel();
    let search = Arc::new(search);
    for (ix, root) in roots.iter().cloned().enumerate() {
        let (sender, search) = (sender.clone(), search.clone());
        thread::spawn(move || drop(sender.send((ix, search(&root)))));
    }
    drop(sender);
    let mut found = Found::default();
    let mut problems: Vec<Option<String>> = vec![Some("did not answer".into()); roots.len()];
    let mut deadline: Option<Instant> = None;
    for _ in &roots {
        let answer = match deadline {
            None => answers.recv().ok(),
            Some(deadline) => answers.recv_timeout(deadline.saturating_duration_since(Instant::now())).ok(),
        };
        let Some((ix, result)) = answer else { break };
        if ix == 0 {
            deadline = Some(Instant::now() + patience);
        }
        problems[ix] = match result {
            Ok(items) => {
                found.items.extend(items.iter().cloned());
                on_part(items);
                None
            }
            Err(error) => Some(error.to_string()),
        };
    }
    for (ix, (root, problem)) in roots.iter().zip(problems).enumerate() {
        let Some(problem) = problem else { continue };
        if ix == 0 {
            found.home_problem = Some(format!("Recent files cannot be found: the startup disk {problem}."));
        } else {
            let name = shown(&root.file_name().unwrap_or_default().to_string_lossy());
            found.drive_problems.push(format!("{name} {problem}."));
        }
    }
    sort_recent(&mut found.items);
    found
}

pub fn sort_recent(items: &mut Vec<Item>) {
    items.sort_by(|a, b| b.date.cmp(&a.date).then_with(|| a.path.cmp(&b.path)));
    items.dedup_by(|a, b| a.path == b.path);
}

/// The home folder, plus each external drive if wanted.
fn roots(external_drives: bool) -> Vec<PathBuf> {
    let mut roots = vec![home()];
    if !external_drives {
        return roots;
    }
    for entry in fs::read_dir("/Volumes").into_iter().flatten().flatten() {
        // The startup disk appears here as a symlink. Snapshots and hidden folders, such as
        // those of Time Machine, are not user drives.
        let is_dir = entry.file_type().is_ok_and(|kind| kind.is_dir());
        let name = entry.file_name();
        if is_dir && !name.as_bytes().starts_with(b"com.apple.") && !name.as_bytes().starts_with(b".") {
            roots.push(entry.path());
        }
    }
    roots
}

fn spotlight(root: &Path, query: &str) -> io::Result<Vec<PathBuf>> {
    let output = Command::new("/usr/bin/mdfind").arg("-0").arg("-onlyin").arg(root).arg(query).output()?;
    if !output.status.success() {
        return Err(io::Error::other("could not be searched with Spotlight"));
    }
    Ok(output
        .stdout
        .split(|byte| *byte == 0)
        .filter(|path| !path.is_empty())
        .map(|path| PathBuf::from(std::ffi::OsString::from_vec(path.to_vec())))
        .collect())
}

/// Whether Spotlight covers the drive of `root`. Asked when nothing was found, since
/// `mdfind` does not tell an empty answer from a missing index.
fn is_indexed(root: &Path) -> bool {
    // `mdutil` knows drives only, and the home folder is on the startup disk.
    let drive = if root.starts_with("/Volumes") { root } else { Path::new("/") };
    let output = Command::new("/usr/bin/mdutil").arg("-s").arg(drive).output();
    // Without a clear no, nothing recent is the likelier reason.
    output.is_ok_and(|output| !says_no_index(&String::from_utf8_lossy(&output.stdout)))
}

fn says_no_index(status: &str) -> bool {
    status.contains("Indexing disabled") || status.contains("No index")
}

pub fn is_bundle_name(path: &Path) -> bool {
    path.extension()
        .and_then(OsStr::to_str)
        .is_some_and(|ext| BUNDLES.contains(&ext.to_ascii_lowercase().as_str()))
}

/// Leaves out hidden paths, anything inside a bundle, and the user's exclusions.
/// Excluding `~/Library` keeps the cloud drives, which macOS stores there.
struct Exclude {
    library: PathBuf,
    paths: Vec<PathBuf>,
    names: Vec<String>,
}

impl Exclude {
    fn new(patterns: &[String]) -> Self {
        let (paths, names): (Vec<_>, Vec<_>) =
            patterns.iter().cloned().partition(|pattern| pattern.starts_with(['~', '/']));
        let paths = paths.iter().map(|path| expand(path)).collect();
        Self { library: library(), paths, names }
    }

    fn matches(&self, path: &Path) -> bool {
        let in_cloud = path.parent().is_some_and(|folder| cloud_place(folder, &self.library).is_some());
        self.paths.iter().any(|excluded| path.starts_with(excluded) && !(in_cloud && *excluded == self.library))
            || path.components().any(|part| match part {
                Component::Normal(name) => {
                    name.as_bytes().starts_with(b".") || self.names.iter().any(|excluded| name == excluded.as_str())
                }
                _ => false,
            })
            || path.ancestors().skip(1).any(is_bundle_name)
    }
}

fn date_added(path: &Path) -> Option<i64> {
    const ATTR_CMN_ADDEDTIME: u32 = 0x1000_0000;
    #[repr(C, packed(4))]
    struct Reply {
        length: u32,
        added: libc::timespec,
    }
    let path = CString::new(path.as_os_str().as_bytes()).ok()?;
    // SAFETY: both structs are plain data for which all-zero bytes are valid, and the
    // kernel writes at most `size_of::<Reply>()` bytes to `reply`.
    unsafe {
        let mut request: libc::attrlist = std::mem::zeroed();
        request.bitmapcount = libc::ATTR_BIT_MAP_COUNT;
        request.commonattr = ATTR_CMN_ADDEDTIME;
        let mut reply: Reply = std::mem::zeroed();
        let status = libc::getattrlist(
            path.as_ptr(),
            (&raw mut request).cast(),
            (&raw mut reply).cast(),
            size_of::<Reply>(),
            libc::FSOPT_NOFOLLOW,
        );
        let added = reply.added;
        // File systems that do not record the date report a short reply or zero.
        (status == 0 && reply.length as usize >= size_of::<Reply>() && added.tv_sec > 0)
            .then_some(added.tv_sec)
    }
}

pub fn cache_file(name: &str) -> PathBuf {
    home().join("Library/Caches/bring_it_here").join(name)
}

/// The window size left by the previous launch.
pub fn load_window_size() -> Option<(f32, f32)> {
    let text = fs::read_to_string(cache_file("window")).ok()?;
    let (width, height) = text.split_once(' ')?;
    let size: (f32, f32) = (width.parse().ok()?, height.parse().ok()?);
    (size.0.is_finite() && size.1.is_finite()).then_some(size)
}

/// The part of the width that the tray had in the previous launch.
pub fn load_tray_share() -> Option<f32> {
    let share: f32 = fs::read_to_string(cache_file("tray")).ok()?.trim().parse().ok()?;
    (0.0..=1.0).contains(&share).then_some(share)
}

pub fn save_tray_share(share: f32) -> io::Result<()> {
    replace_file(&cache_file("tray"), share.to_string().as_bytes())
}

pub fn save_window_size(width: f32, height: f32) -> io::Result<()> {
    replace_file(&cache_file("window"), format!("{width} {height}").as_bytes())
}

/// The previous results, without the items that no longer exist. Empty if a drive that
/// does not answer would hold back the launch.
pub fn load_cache(recency: Recency) -> Vec<Item> {
    let (sender, items) = mpsc::channel();
    thread::spawn(move || drop(sender.send(read_cache(recency))));
    items.recv_timeout(Duration::from_secs(1)).unwrap_or_default()
}

fn read_cache(recency: Recency) -> Vec<Item> {
    let bytes = fs::read(cache_file("recent")).unwrap_or_default();
    let mut items: Vec<Item> = bytes
        .split(|byte| *byte == 0)
        .filter(|path| !path.is_empty())
        .filter_map(|path| Item::read(PathBuf::from(OsStr::from_bytes(path)), recency))
        .collect();
    sort_recent(&mut items);
    items
}

pub fn save_cache(items: &[Item]) -> io::Result<()> {
    let mut bytes = Vec::new();
    for item in items.iter().take(CACHE_LIMIT) {
        bytes.extend_from_slice(item.path.as_os_str().as_bytes());
        bytes.push(0);
    }
    replace_file(&cache_file("recent"), &bytes)
}

/// Writes then renames, so that a second instance never reads half a file.
pub fn replace_file(file: &Path, bytes: &[u8]) -> io::Result<()> {
    if let Some(folder) = file.parent() {
        fs::create_dir_all(folder)?;
    }
    static COUNT: AtomicU64 = AtomicU64::new(0);
    let partial = file.with_extension(format!("{}-{}", std::process::id(), COUNT.fetch_add(1, Ordering::Relaxed)));
    fs::write(&partial, bytes)?;
    fs::rename(partial, file)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::macos::fs::FileTimesExt;
    use std::os::unix::fs::PermissionsExt;

    #[test]
    fn noise_is_excluded() {
        let exclude = Exclude::new(&["/Users/me/Library", "node_modules", "target"].map(String::from));
        for noisy in [
            "/Users/me/Library/Caches/x",
            "/Users/me/code/.git/HEAD",
            "/Users/me/code/node_modules/a/index.js",
            "/Users/me/code/target/debug/app",
            "/Users/me/Downloads/Tool.app/Contents/Info.plist",
        ] {
            assert!(exclude.matches(Path::new(noisy)), "{noisy}");
        }
        for wanted in ["/Users/me/Downloads/Tool.app", "/Users/me/targets/plan.md", "/Volumes/USB/Library/a.pdf"] {
            assert!(!exclude.matches(Path::new(wanted)), "{wanted}");
        }
    }

    #[test]
    fn cloud_drives_are_searched_although_they_are_in_the_library() {
        let exclude = Exclude::new(&["~/Library", "node_modules"].map(String::from));
        for wanted in [
            "Mobile Documents/com~apple~CloudDocs/Budget.xlsx",
            "Mobile Documents/com~apple~CloudDocs/Trips/2026/plan.pdf",
            "Mobile Documents/com~apple~Pages/Documents/Letter.pages",
            "Mobile Documents/iCloud~md~obsidian/Documents/Vault/note.md",
            "CloudStorage/OneDrive-Personal/Budget.xlsx",
            "CloudStorage/GoogleDrive-me@example.com/My Drive/plan.pdf",
            "CloudStorage/Dropbox/Trips/plan.pdf",
        ] {
            assert!(!exclude.matches(&library().join(wanted)), "{wanted}");
        }
        for noisy in [
            "Caches/x",
            "Mobile Documents/com~apple~CloudDocs",
            "Mobile Documents/com~apple~CloudDocs/.Trash/old.pdf",
            "Mobile Documents/com~apple~CloudDocs/site/node_modules/a.js",
            "Mobile Documents/com~apple~Pages/Documents",
            "Mobile Documents/com~apple~Pages/Documents/Letter.pages/Data/image.png",
            "Mobile Documents/iCloud~com~example/store.sqlite",
            "Mobile Documents/iCloud~com~example/Data/store.sqlite",
            "CloudStorage/OneDrive-Personal",
            "CloudStorage/GoogleDrive-me@example.com/.Trash/old.pdf",
        ] {
            assert!(exclude.matches(&library().join(noisy)), "{noisy}");
        }
    }

    #[test]
    fn a_cloud_drive_can_be_excluded() {
        let exclude = Exclude::new(&["~/Library", "~/Library/Mobile Documents"].map(String::from));
        assert!(exclude.matches(&library().join("Mobile Documents/com~apple~CloudDocs/Budget.xlsx")));
        assert!(!exclude.matches(&library().join("CloudStorage/OneDrive-Personal/Budget.xlsx")));
    }

    #[test]
    fn cloud_folders_are_named_as_in_finder() {
        for (folder, name) in [
            ("Mobile Documents/com~apple~CloudDocs", "iCloud Drive"),
            ("Mobile Documents/com~apple~CloudDocs/Trips", "iCloud Drive/Trips"),
            ("Mobile Documents/com~apple~Pages/Documents", "iCloud Drive/Pages"),
            ("Mobile Documents/com~apple~Pages/Documents/Letters", "iCloud Drive/Pages/Letters"),
            ("CloudStorage/OneDrive-Personal/Letters", "OneDrive-Personal/Letters"),
            ("Caches", "~/Library/Caches"),
        ] {
            assert_eq!(place(&library().join(folder)), name);
        }
        assert_eq!(place(&home().join("Downloads")), "~/Downloads");
        assert_eq!(place(Path::new("/Volumes/USB")), "/Volumes/USB");
    }

    #[test]
    fn a_refused_cloud_drive_is_named() {
        // The usual name starts with a dot, and hidden folders are left out.
        let root = tempfile::Builder::new().prefix("home").tempdir().unwrap();
        let home = root.path();
        let library = &home.join("Library");
        let [icloud, other] = ["Mobile Documents/com~apple~CloudDocs", "CloudStorage/OneDrive-Personal"].map(|path| library.join(path));
        let nothing = Exclude { library: library.into(), paths: vec![], names: vec![] };
        assert!(refused_places(home, &nothing).is_empty(), "no cloud drives");
        for drive in [&icloud, &other] {
            fs::create_dir_all(drive).unwrap();
        }
        assert!(refused_places(home, &nothing).is_empty(), "both may be read");
        for drive in [&icloud, &other] {
            fs::set_permissions(drive, fs::Permissions::from_mode(0o000)).unwrap();
        }
        let refused = refused_places(home, &nothing);
        assert_eq!(refused, ["iCloud Drive", "OneDrive-Personal"]);
        fs::set_permissions(&icloud, fs::Permissions::from_mode(0o700)).unwrap();
        assert_eq!(refused_places(home, &nothing), ["OneDrive-Personal"]);
        fs::set_permissions(library.join("Mobile Documents"), fs::Permissions::from_mode(0o300)).unwrap();
        assert_eq!(refused_places(home, &nothing), ["iCloud Drive", "OneDrive-Personal"]);
        let excluded = Exclude { paths: vec![library.join("Mobile Documents")], ..nothing };
        assert_eq!(refused_places(home, &excluded).len(), 1);
        for folder in [&library.join("Mobile Documents"), &other] {
            fs::set_permissions(folder, fs::Permissions::from_mode(0o700)).unwrap();
        }
    }

    #[test]
    fn a_refused_home_folder_is_named() {
        let root = tempfile::Builder::new().prefix("home").tempdir().unwrap();
        let home = root.path();
        let nothing = Exclude { library: home.join("Library"), paths: vec![], names: vec![] };
        let set_mode = |name: &str, mode| fs::set_permissions(home.join(name), fs::Permissions::from_mode(mode)).unwrap();
        for name in PROTECTED {
            fs::create_dir(home.join(name)).unwrap();
        }
        assert!(refused_places(home, &nothing).is_empty(), "all may be read");
        set_mode("Downloads", 0o000);
        assert_eq!(refused_places(home, &nothing), ["Downloads"]);
        set_mode("Documents", 0o000);
        assert_eq!(refused_places(home, &nothing), ["Downloads", "Documents"]);
        let excluded = Exclude { paths: vec![home.join("Documents")], ..nothing };
        assert_eq!(refused_places(home, &excluded), ["Downloads"]);
        for name in PROTECTED {
            set_mode(name, 0o700);
        }
    }

    #[test]
    fn a_long_wait_is_announced_once_and_keeps_the_result() {
        let mut waited = 0;
        assert_eq!(wait_for(|| 1, Duration::from_secs(60), || waited += 1), 1);
        assert_eq!(waited, 0);
        let slow = || {
            thread::sleep(Duration::from_millis(50));
            2
        };
        assert_eq!(wait_for(slow, Duration::ZERO, || waited += 1), 2);
        assert_eq!(waited, 1);
    }

    #[test]
    fn a_file_is_added_when_it_is_created_at_the_earliest() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("a");
        let file = fs::File::create(&path).unwrap();
        let created = SystemTime::now() + Duration::from_secs(1000);
        file.set_times(fs::FileTimes::new().set_created(created)).unwrap();
        assert_eq!(Item::read(path, Recency::DateAdded).unwrap().added, unix(Ok(created)));
    }

    #[test]
    fn a_drive_that_hangs_or_fails_holds_nothing_back() {
        let item = |name: &str| Item {
            path: name.into(), name: name.into(), is_dir: false, size: 1, added: 1, date: 1,
        };
        let search = move |root: &Path| match root.to_str().unwrap() {
            "/Volumes/hangs" => loop {
                thread::park();
            },
            "/Volumes/bare" => Err(io::Error::other("has no Spotlight index")),
            root => Ok(vec![item(root)]),
        };
        let roots = |names: &[&str]| names.iter().map(PathBuf::from).collect();
        let mut parts = 0;
        let all = roots(&["/home", "/Volumes/hangs", "/Volumes/bare", "/Volumes/usb"]);
        let found = gather(all, Duration::from_millis(300), search, |_| parts += 1);
        assert_eq!((found.items.len(), parts, found.home_problem), (2, 2, None));
        assert_eq!(found.drive_problems, ["hangs did not answer.", "bare has no Spotlight index."]);
        // Only the home folder is worth a warning of its own.
        let found = gather(roots(&["/Volumes/bare", "/Volumes/usb"]), Duration::from_secs(5), search, |_| {});
        assert!(found.home_problem.unwrap().contains("no Spotlight index") && found.items.len() == 1);
    }

    #[test]
    fn a_missing_index_is_told_from_an_unclear_answer() {
        assert!(says_no_index("/Volumes/USB:\n\tIndexing disabled. \n") && says_no_index("/Volumes/USB:\n\tNo index. \n"));
        assert!(!says_no_index("/:\n\tIndexing enabled. \n") && !says_no_index("\tError: unknown indexing state.\n"));
    }

    #[test]
    fn names_cannot_give_orders_to_the_terminal() {
        assert_eq!(shown("a\u{1b}[2J\n\u{202e}fdp.exe"), "a\u{fffd}[2J\u{fffd}\u{fffd}fdp.exe");
        assert_eq!(tilde(&home().join("a\u{7}/日本.txt")), "~/a\u{fffd}/日本.txt");
    }

    #[test]
    fn date_added_is_arrival_not_modification() {
        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().join("old.txt");
        let file = fs::File::create(&path).unwrap();
        file.set_modified(std::time::UNIX_EPOCH + std::time::Duration::from_secs(1_000_000)).unwrap();
        let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_secs() as i64;
        let item = Item::read(path.clone(), Recency::DateAdded).unwrap();
        assert_eq!(item.date, item.added);
        assert_eq!(Item::read(path, Recency::DateModified).unwrap().date, 1_000_000);
        assert!((now - item.added).abs() < 60, "added {} now {now}", item.added);
    }
}
