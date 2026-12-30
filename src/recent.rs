//! Finds recent files and folders, using Spotlight and a small on-disk cache.

use crate::settings::{Recency, Settings, expand};
use std::ffi::{CString, OsStr};
use std::os::unix::ffi::{OsStrExt, OsStringExt};
use std::path::{Component, Path, PathBuf};
use std::process::Command;
use std::time::{SystemTime, UNIX_EPOCH};
use std::{fs, io};

const CACHE_LIMIT: usize = 500;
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
        let added = date_added(&path).unwrap_or(modified);
        Some(Self {
            name: path.file_name()?.to_string_lossy().into_owned(),
            is_dir: meta.is_dir(),
            size: if meta.is_dir() { 0 } else { meta.len() },
            added,
            date: match recency {
                Recency::DateAdded => added,
                Recency::DateModified => modified,
                Recency::DateCreated => unix(meta.created()),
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

/// `/Users/me/Documents` becomes `~/Documents`.
pub fn tilde(path: &Path) -> String {
    match path.strip_prefix(home()) {
        Ok(rest) if rest.as_os_str().is_empty() => "~".into(),
        Ok(rest) => format!("~/{}", rest.display()),
        Err(_) => path.display().to_string(),
    }
}

/// Items from the last `days` days, most recent first. Slow: run it in the background.
pub fn fetch(days: u32, settings: &Settings) -> Vec<Item> {
    let attribute = match settings.recency {
        Recency::DateAdded => "kMDItemDateAdded",
        Recency::DateModified => "kMDItemFSContentChangeDate",
        Recency::DateCreated => "kMDItemFSCreationDate",
    };
    let query = format!("{attribute} >= $time.today(-{days})");
    let exclude = Exclude::new(&settings.exclude);
    let mut items: Vec<Item> = std::thread::scope(|scope| {
        let searches: Vec<_> = roots(settings.external_drives)
            .into_iter()
            .map(|root| {
                let (query, exclude) = (&query, &exclude);
                scope.spawn(move || {
                    spotlight(&root, query)
                        .unwrap_or_default()
                        .into_iter()
                        .filter(|path| !exclude.matches(path))
                        .filter_map(|path| Item::read(path, settings.recency))
                        .collect::<Vec<_>>()
                })
            })
            .collect();
        searches.into_iter().flat_map(|s| s.join().unwrap_or_default()).collect()
    });
    sort_recent(&mut items);
    items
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
        // The startup disk appears here as a symlink; snapshots are not user drives.
        let is_dir = entry.file_type().is_ok_and(|kind| kind.is_dir());
        if is_dir && !entry.file_name().as_bytes().starts_with(b"com.apple.") {
            roots.push(entry.path());
        }
    }
    roots
}

fn spotlight(root: &Path, query: &str) -> io::Result<Vec<PathBuf>> {
    let output = Command::new("/usr/bin/mdfind").arg("-0").arg("-onlyin").arg(root).arg(query).output()?;
    Ok(output
        .stdout
        .split(|byte| *byte == 0)
        .filter(|path| !path.is_empty())
        .map(|path| PathBuf::from(std::ffi::OsString::from_vec(path.to_vec())))
        .collect())
}

fn is_bundle_name(path: &Path) -> bool {
    path.extension()
        .and_then(OsStr::to_str)
        .is_some_and(|ext| BUNDLES.contains(&ext.to_ascii_lowercase().as_str()))
}

/// Leaves out hidden paths, anything inside a bundle, and the user's exclusions.
struct Exclude {
    paths: Vec<PathBuf>,
    names: Vec<String>,
}

impl Exclude {
    fn new(patterns: &[String]) -> Self {
        let (paths, names): (Vec<_>, Vec<_>) =
            patterns.iter().cloned().partition(|pattern| pattern.starts_with(['~', '/']));
        Self { paths: paths.iter().map(|path| expand(path)).collect(), names }
    }

    fn matches(&self, path: &Path) -> bool {
        self.paths.iter().any(|excluded| path.starts_with(excluded))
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

/// The previous results, without the items that no longer exist.
pub fn load_cache(recency: Recency) -> Vec<Item> {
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
    let partial = file.with_extension(std::process::id().to_string());
    fs::write(&partial, bytes)?;
    fs::rename(partial, file)
}

#[cfg(test)]
mod tests {
    use super::*;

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
