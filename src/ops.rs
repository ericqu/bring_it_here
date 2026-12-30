//! Copies, moves and undoes.
//!
//! Two rules hold at every moment: a complete copy of each item exists somewhere, and
//! nothing is ever overwritten.

use crate::plan::{Planned, Step, Verb, numbered};
use crate::recent::{home, replace_file, shown, tilde};
use crate::settings::OnCollision;
use serde::{Deserialize, Serialize};
use std::ffi::{CString, c_char, c_int};
use std::fs::{self, File, Metadata};
use std::io::{self, ErrorKind, Read, Write};
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::{DirBuilderExt, FileTypeExt, MetadataExt};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

#[derive(Clone, Debug, PartialEq)]
pub enum Fate {
    /// In place. A problem means that a moved item's original was kept, and the item then
    /// counts as copied; that it could not be removed; or that this cannot be undone.
    Brought { to: PathBuf, renamed: bool, problem: Option<String> },
    Skipped(String),
    Failed(String),
}

#[derive(Clone, Debug, PartialEq)]
pub struct Finished {
    pub from: PathBuf,
    pub verb: Verb,
    pub fate: Fate,
}

impl Finished {
    pub fn has_failed(&self) -> bool {
        matches!(self.fate, Fate::Failed(_))
    }

    pub fn is_clean(&self) -> bool {
        matches!(self.fate, Fate::Brought { problem: None, .. } | Fate::Skipped(_))
    }
}

/// A line of the history: one item that was brought.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Entry {
    /// Items brought together have the same number.
    run: u64,
    pub at: i64,
    pub verb: Verb,
    pub from: PathBuf,
    pub to: PathBuf,
    /// Tells whether the item has changed since.
    fingerprint: String,
}

#[derive(Clone)]
pub struct Operator {
    pub history: PathBuf,
    /// Moves an item to the Trash. Replaced in tests.
    pub trash: fn(&Path) -> io::Result<()>,
}

impl Default for Operator {
    fn default() -> Self {
        Self {
            history: home().join("Library/Application Support/bring_it_here/history.jsonl"),
            trash: |path| trash(path).map(drop),
        }
    }
}

impl Operator {
    /// Brings each planned item, going on to the next if one fails. Stops between items
    /// once `stop` is set. `on_item` is told how many are done.
    pub fn bring(
        &self,
        planned: &[Planned],
        on_collision: OnCollision,
        stop: &AtomicBool,
        on_item: impl Fn(usize),
    ) -> Vec<Finished> {
        let mut history = self.open_history();
        let run = SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |time| time.as_nanos() as u64);
        let mut finished = Vec::new();
        for item in planned {
            if stop.load(Ordering::Relaxed) {
                break;
            }
            // What was done, which can differ from what was asked.
            let mut verb = item.verb;
            let fate = match (&item.step, &mut history) {
                (Step::Skip(reason), _) => Fate::Skipped(reason.clone()),
                // Without a history there is no undo, so nothing is started.
                (_, Err(error)) => Fate::Failed(format!("the undo history cannot be written: {error}")),
                (Step::Bring { to, renamed }, Ok(history)) => {
                    let fate;
                    (fate, verb) = bring_one(&item.from, to, *renamed, item.verb, on_collision);
                    match fate {
                        Fate::Brought { to, renamed, problem } => {
                            let saved = record(history, run, &item.from, verb, &to);
                            let unsaved = saved.err().map(|error| format!("cannot be undone: {error}"));
                            Fate::Brought { to, renamed, problem: problem.or(unsaved) }
                        }
                        other => other,
                    }
                }
            };
            finished.push(Finished { from: item.from.clone(), verb, fate });
            on_item(finished.len());
        }
        finished
    }

    fn open_history(&self) -> io::Result<File> {
        if let Some(folder) = self.history.parent() {
            fs::create_dir_all(folder)?;
        }
        File::options().append(true).create(true).open(&self.history)
    }

    /// The items brought last that have not been undone.
    pub fn last_run(&self) -> Vec<Entry> {
        let text = fs::read_to_string(&self.history).unwrap_or_default();
        let entries: Vec<Entry> = text.lines().filter_map(|line| serde_json::from_str(line).ok()).collect();
        let last = entries.last().map(|entry| entry.run);
        entries.into_iter().filter(|entry| Some(entry.run) == last).collect()
    }

    /// Undoes the last run, latest item first. Items that cannot be undone are left
    /// exactly as they are, with the reason.
    pub fn undo(&self) -> Vec<(Entry, Result<(), Refusal>)> {
        let mut outcomes = Vec::new();
        for entry in self.last_run().into_iter().rev() {
            let outcome = check(&entry).and_then(|()| {
                let result = match entry.verb {
                    Verb::Move => relocate(&entry.to, &entry.from).map(Moved::problem),
                    Verb::Copy => (self.trash)(&entry.to).map(|()| None).map_err(Trouble::from),
                };
                match result {
                    Ok(None) => Ok(()),
                    // Back in its place, but still here too.
                    Ok(Some(problem)) => Err(Refusal { reason: problem, try_again: false }),
                    Err(error) => Err(Refusal { reason: error.to_string(), try_again: true }),
                }
            });
            if !matches!(&outcome, Err(refusal) if refusal.try_again)
                && let Err(error) = self.forget(&entry)
            {
                // Undoing twice is harmless: the item is then found missing.
                eprintln!("bring: could not update the undo history: {error}");
            }
            outcomes.push((entry, outcome));
        }
        outcomes
    }

    /// Drops the last run from the history without undoing it, so that the one before it
    /// can be undone. The files stay as they are.
    pub fn forget_last(&self) -> io::Result<Vec<Entry>> {
        let entries = self.last_run();
        entries.iter().try_for_each(|entry| self.forget(entry))?;
        Ok(entries)
    }

    fn forget(&self, done: &Entry) -> io::Result<()> {
        let text = fs::read_to_string(&self.history)?;
        let is_done = |line: &&str| serde_json::from_str::<Entry>(line).is_ok_and(|entry| entry == *done);
        let kept: String = text.lines().filter(|line| !is_done(line)).flat_map(|line| [line, "\n"]).collect();
        replace_file(&self.history, kept.as_bytes())
    }
}

fn record(history: &mut File, run: u64, from: &Path, verb: Verb, to: &Path) -> io::Result<()> {
    let entry = Entry {
        run,
        at: SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |time| time.as_secs() as i64),
        verb,
        from: from.to_path_buf(),
        to: to.to_path_buf(),
        fingerprint: fingerprint(to)?,
    };
    let mut line = serde_json::to_string(&entry)?;
    line.push('\n');
    history.write_all(line.as_bytes())?;
    history.sync_data()
}

// ---- Undo ----

#[derive(Clone, Debug, PartialEq)]
pub struct Refusal {
    pub reason: String,
    /// The obstacle may go away, so the item stays in the history.
    pub try_again: bool,
}

/// Whether an item can still be undone.
pub fn check(entry: &Entry) -> Result<(), Refusal> {
    let refuse = |reason: &str, try_again| Err(Refusal { reason: reason.into(), try_again });
    match fingerprint(&entry.to) {
        Ok(now) if now == entry.fingerprint => {}
        Ok(_) => return refuse("has changed since", false),
        Err(error) if error.kind() == ErrorKind::NotFound => {
            return refuse("is no longer there", is_on_missing_drive(&entry.to));
        }
        Err(error) => return refuse(&error.to_string(), true),
    }
    if entry.verb == Verb::Move {
        match exists(&entry.from) {
            Ok(false) => {}
            Ok(true) => return refuse("its original place is taken", true),
            Err(error) => return refuse(&error.to_string(), true),
        }
        if !entry.from.parent().is_some_and(Path::is_dir) {
            return refuse("its original folder is not there", true);
        }
    }
    Ok(())
}

/// Whether the item was on a drive that is not connected now.
fn is_on_missing_drive(path: &Path) -> bool {
    let drive = path.strip_prefix("/Volumes").ok().and_then(|rest| rest.iter().next());
    drive.is_some_and(|drive| !Path::new("/Volumes").join(drive).exists())
}

/// The names, sizes and modification dates of everything in an item.
fn fingerprint(path: &Path) -> io::Result<String> {
    fn add(path: &Path, name: &[u8], hash: &mut u64) -> io::Result<()> {
        // FNV-1a: the history outlives this build, so the hash must never change.
        let mut mix = |bytes: &[u8]| {
            for byte in bytes {
                *hash = (*hash ^ u64::from(*byte)).wrapping_mul(0x100_0000_01b3);
            }
        };
        let meta = fs::symlink_metadata(path)?;
        mix(&(name.len() as u64).to_le_bytes());
        mix(name);
        if meta.is_dir() {
            mix(b"folder");
            for child in sorted_children(path)? {
                add(&path.join(&child), child.as_bytes(), hash)?;
            }
            // Without a mark for the end, a child could pass for a sibling.
            *hash = (*hash ^ 0xff).wrapping_mul(0x100_0000_01b3);
        } else {
            mix(&meta.len().to_le_bytes());
            mix(&meta.mtime().to_le_bytes());
            mix(&meta.mtime_nsec().to_le_bytes());
        }
        Ok(())
    }
    let mut hash = 0xcbf2_9ce4_8422_2325;
    add(path, b"", &mut hash)?;
    Ok(format!("{hash:016x}"))
}

/// Finder adds `.DS_Store` to folders just by showing them, so it never counts.
fn sorted_children(folder: &Path) -> io::Result<Vec<std::ffi::OsString>> {
    let mut names = fs::read_dir(folder)?
        .map(|child| child.map(|child| child.file_name()))
        .collect::<io::Result<Vec<_>>>()?;
    names.retain(|name| name != ".DS_Store");
    names.sort();
    Ok(names)
}

/// Returns where the item is in the Trash.
fn trash(path: &Path) -> io::Result<Option<PathBuf>> {
    use objc2_foundation::{NSFileManager, NSString, NSURL};
    let text = path.to_str().ok_or_else(|| io::Error::other("the name is not valid text"))?;
    objc2::rc::autoreleasepool(|_| {
        let url = NSURL::fileURLWithPath(&NSString::from_str(text));
        let mut trashed = None;
        NSFileManager::defaultManager()
            .trashItemAtURL_resultingItemURL_error(&url, Some(&mut trashed))
            .map_err(|error| io::Error::other(error.localizedDescription().to_string()))?;
        Ok(trashed.and_then(|url| url.path()).map(|path| PathBuf::from(path.to_string())))
    })
}

// ---- Copy and move ----

/// Brings one item, and says what was done: a move whose original had to be kept whole
/// is a copy.
fn bring_one(from: &Path, to: &Path, mut renamed: bool, verb: Verb, on_collision: OnCollision) -> (Fate, Verb) {
    let (Some(destination), Some(name)) = (to.parent(), from.file_name()) else {
        return (Fate::Failed("has no name".into()), verb);
    };
    let mut to = to.to_path_buf();
    // The name was free when the plan was made. If it was taken since, choose another.
    for _ in 0..100 {
        let result = match verb {
            Verb::Copy => copy(from, &to).map(|()| (None, verb)),
            Verb::Move => relocate(from, &to).map(|moved| match moved {
                Moved::Done => (None, verb),
                Moved::Copied(problem) => (Some(problem), Verb::Copy),
                Moved::Stuck(problem) => (Some(problem), verb),
            }),
        };
        match result {
            Ok((problem, done)) => return (Fate::Brought { to, renamed, problem }, done),
            Err(Trouble::Taken) if on_collision == OnCollision::Skip => {
                return (Fate::Skipped("that name is taken".into()), verb);
            }
            Err(Trouble::Taken) => {
                let is_dir = fs::symlink_metadata(from).is_ok_and(|meta| meta.is_dir());
                let mut problem = None;
                let free = |name: &str| match exists(&destination.join(name)) {
                    Ok(is_taken) => !is_taken,
                    // The same would happen for every name, so stop looking.
                    Err(error) => {
                        problem = Some(error);
                        true
                    }
                };
                let free = numbered(&name.to_string_lossy(), is_dir, free);
                if let Some(error) = problem {
                    return (Fate::Failed(error.to_string()), verb);
                }
                let Some(free) = free else { break };
                to = destination.join(free);
                renamed = true;
            }
            Err(Trouble::Other(error)) => return (Fate::Failed(error.to_string()), verb),
        }
    }
    (Fate::Failed("no free name was found".into()), verb)
}

#[derive(Debug)]
enum Trouble {
    /// There is already something with that name. Nothing was changed.
    Taken,
    Other(io::Error),
}

impl From<io::Error> for Trouble {
    fn from(error: io::Error) -> Self {
        Self::Other(error)
    }
}

impl std::fmt::Display for Trouble {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        match self {
            Self::Taken => f.write_str("that name is taken"),
            Self::Other(error) => error.fmt(f),
        }
    }
}

fn copy(from: &Path, to: &Path) -> Result<(), Trouble> {
    if exists(to)? {
        return Err(Trouble::Taken);
    }
    let staged = Staged::copy(from, to)?;
    compare(from, &staged.item, Depth::Sizes)?;
    rename_new(&staged.item, to)
}

/// How a move ended, once the item is in its new place.
enum Moved {
    Done,
    /// The original was kept whole, so the item was in effect copied.
    Copied(String),
    /// The original could not be removed, maybe only in part.
    Stuck(String),
}

impl Moved {
    fn problem(self) -> Option<String> {
        match self {
            Self::Done => None,
            Self::Copied(problem) | Self::Stuck(problem) => Some(problem),
        }
    }
}

#[cfg(test)]
thread_local! {
    /// Called just before a moved item's original is removed.
    static BEFORE_REMOVING: std::cell::Cell<Option<fn(&Path)>> = const { std::cell::Cell::new(None) };
}

fn relocate(from: &Path, to: &Path) -> Result<Moved, Trouble> {
    match rename_new(from, to) {
        Err(Trouble::Other(error)) if error.raw_os_error() == Some(libc::EXDEV) => {}
        done => return done.map(|()| Moved::Done),
    }
    // Another drive. The original goes only once an identical copy is safely in place,
    // and only if all of it can go: a half-removed original helps no one.
    removable(from)?;
    let before = fingerprint(from)?;
    let staged = Staged::copy(from, to)?;
    compare(from, &staged.item, Depth::Contents)?;
    rename_new(&staged.item, to)?;
    // The copy is in place: from here on, a problem keeps the original but is no failure.
    let kept = |why: String| Ok(Moved::Copied(format!("the original was kept: {why}")));
    if let Err(error) = flush(to) {
        return kept(format!("the copy may not be stored yet ({error})"));
    }
    #[cfg(test)]
    if let Some(hook) = BEFORE_REMOVING.get() {
        hook(from);
    }
    // Something written to the original during the copy would be lost with it.
    match fingerprint(from) {
        Ok(now) if now == before => {}
        Ok(_) => return kept("it changed meanwhile".into()),
        Err(error) => return kept(error.to_string()),
    }
    let removed = match fs::symlink_metadata(from).map(|meta| meta.is_dir()) {
        Ok(true) => fs::remove_dir_all(from),
        Ok(false) => fs::remove_file(from),
        Err(error) => Err(error),
    };
    // Part of it may be gone, so this is no copy that undo could simply trash.
    Ok(match removed {
        Ok(()) => Moved::Done,
        Err(error) => Moved::Stuck(format!("the original could not be removed: {error}")),
    })
}

/// Fails, saying why, if the item could not be removed whole once it is copied.
fn removable(path: &Path) -> io::Result<()> {
    use std::os::macos::fs::MetadataExt as _;
    const LOCKED: u32 = libc::UF_IMMUTABLE | libc::UF_APPEND | libc::SF_IMMUTABLE | libc::SF_APPEND;
    let writable = |folder: &Path| {
        // SAFETY: a valid C string.
        c_path(folder).is_ok_and(|folder| unsafe { libc::access(folder.as_ptr(), libc::W_OK) } == 0)
    };
    let refuse = |what: &str, path: &Path| Err(io::Error::other(format!("{} {what}", tilde(path))));
    if let Some(parent) = path.parent().filter(|parent| !writable(parent)) {
        return refuse("is read-only, so the original could not be removed", parent);
    }
    fn walk(path: &Path, writable: &dyn Fn(&Path) -> bool) -> io::Result<()> {
        let refuse = |what: &str| Err(io::Error::other(format!("{} {what}", tilde(path))));
        let meta = fs::symlink_metadata(path)?;
        if meta.st_flags() & LOCKED != 0 {
            return refuse("is locked, so the original could not be removed");
        }
        if !deletable(path) {
            return refuse("is protected from being deleted, so the original could not be removed");
        }
        if meta.is_dir() {
            if !writable(path) {
                return refuse("is read-only, so the original could not be removed");
            }
            for child in fs::read_dir(path)? {
                walk(&child?.path(), writable)?;
            }
        }
        Ok(())
    }
    walk(path, &writable)
}

/// Whether the permissions allow removing this very item. An access list can forbid it in
/// a folder that is writable, as macOS does for `~/Documents` and `~/Downloads`.
fn deletable(path: &Path) -> bool {
    /// From `sys/unistd.h`.
    const DELETE_OK: c_int = 1 << 12;
    let Ok(path) = c_path(path) else { return false };
    // SAFETY: a valid C string.
    let status = unsafe { libc::faccessat(libc::AT_FDCWD, path.as_ptr(), DELETE_OK, libc::AT_SYMLINK_NOFOLLOW) };
    // Any other error says nothing about the permissions.
    status == 0 || !matches!(io::Error::last_os_error().raw_os_error(), Some(libc::EACCES | libc::EPERM))
}

/// A copy being made in a hidden folder beside its final place, and removed if it is not
/// put there. The folder is always one that we created.
struct Staged {
    folder: PathBuf,
    item: PathBuf,
}

impl Staged {
    fn copy(from: &Path, to: &Path) -> io::Result<Self> {
        static COUNT: AtomicU64 = AtomicU64::new(0);
        let no_name = || io::Error::other("has no name");
        let folder = to.parent().ok_or_else(no_name)?.join(format!(
            ".bring-{}-{}.partial",
            std::process::id(),
            COUNT.fetch_add(1, Ordering::Relaxed)
        ));
        // Fails if the folder exists, so what is removed later can only be ours. Only we
        // can look inside, while the copy does not have its own permissions yet.
        fs::DirBuilder::new().mode(0o700).create(&folder)?;
        let staged = Self { item: folder.join(from.file_name().ok_or_else(no_name)?), folder };
        // An item that is a symlink is copied as a symlink, even if it leads nowhere.
        let flags = libc::COPYFILE_CLONE | libc::COPYFILE_ACL | libc::COPYFILE_RECURSIVE | libc::COPYFILE_NOFOLLOW;
        let (source, target) = (c_path(from)?, c_path(&staged.item)?);
        // SAFETY: both paths are valid C strings, and a null state is allowed.
        let status = unsafe { libc::copyfile(source.as_ptr(), target.as_ptr(), std::ptr::null_mut(), flags) };
        // On an error, `staged` is dropped here and cleans up.
        if status == 0 {
            return Ok(staged);
        }
        let error = io::Error::last_os_error();
        Err(match error.raw_os_error() {
            Some(libc::ENOTSUP) => match find_special(from) {
                Some(special) => io::Error::other(format!("{} is a pipe or socket, which cannot be copied", tilde(&special))),
                None => error,
            },
            _ => error,
        })
    }
}

/// The first pipe, socket or device in an item.
fn find_special(path: &Path) -> Option<PathBuf> {
    let kind = fs::symlink_metadata(path).ok()?.file_type();
    if kind.is_fifo() || kind.is_socket() || kind.is_block_device() || kind.is_char_device() {
        return Some(path.to_path_buf());
    }
    if !kind.is_dir() {
        return None;
    }
    fs::read_dir(path).ok()?.flatten().find_map(|child| find_special(&child.path()))
}

impl Drop for Staged {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.folder);
    }
}

/// Renames in one step, and never onto something that exists.
fn rename_new(from: &Path, to: &Path) -> Result<(), Trouble> {
    let (source, target) = (c_path(from)?, c_path(to)?);
    // SAFETY: both paths are valid C strings.
    let status = unsafe { libc::renamex_np(source.as_ptr(), target.as_ptr(), libc::RENAME_EXCL) };
    if status == 0 {
        return Ok(());
    }
    let error = io::Error::last_os_error();
    match error.raw_os_error() {
        Some(libc::EEXIST | libc::ENOTEMPTY) => Err(Trouble::Taken),
        // Some drives, such as FAT ones, cannot do both at once. Known issue: something
        // that appears between the check and the rename is overwritten.
        Some(libc::ENOTSUP) if exists(to)? => Err(Trouble::Taken),
        Some(libc::ENOTSUP) => Ok(fs::rename(from, to)?),
        _ => Err(error.into()),
    }
}

/// Waits until everything on the drive that holds `path` is stored for good.
fn flush(path: &Path) -> io::Result<()> {
    unsafe extern "C" {
        fn sync_volume_np(path: *const c_char, flags: c_int) -> c_int;
    }
    const FULL: c_int = 1;
    const WAIT: c_int = 2;
    let path = c_path(path)?;
    // SAFETY: the path is a valid C string.
    match unsafe { sync_volume_np(path.as_ptr(), FULL | WAIT) } {
        0 => Ok(()),
        _ => Err(io::Error::last_os_error()),
    }
}

#[derive(Clone, Copy, PartialEq)]
enum Depth {
    Sizes,
    Contents,
}

/// Fails unless the copy `b` has the same structure and names as `a`, and the same sizes
/// or contents.
fn compare(a: &Path, b: &Path, depth: Depth) -> io::Result<()> {
    let differs = || io::Error::other(format!("the copy of {} is not identical", tilde(a)));
    let (meta_a, meta_b) = (fs::symlink_metadata(a)?, fs::symlink_metadata(b)?);
    let kind = |meta: &Metadata| meta.mode() & u32::from(libc::S_IFMT);
    if kind(&meta_a) != kind(&meta_b) {
        return Err(differs());
    }
    if meta_a.is_dir() {
        let (children, mut copied) = (sorted_children(a)?, sorted_children(b)?);
        // FAT drives keep the tags of `name` in an extra file named `._name`.
        copied.retain(|name| {
            let tagged = name.as_bytes().strip_prefix(b"._").map(std::ffi::OsStr::from_bytes);
            let is_extra = children.binary_search(name).is_err();
            !(is_extra && tagged.is_some_and(|tagged| children.iter().any(|child| child == tagged)))
        });
        if children != copied {
            return Err(differs());
        }
        return children.iter().try_for_each(|child| compare(&a.join(child), &b.join(child), depth));
    }
    let same = if meta_a.is_symlink() {
        fs::read_link(a)? == fs::read_link(b)?
    } else if meta_a.is_file() {
        meta_a.len() == meta_b.len() && (depth == Depth::Sizes || same_bytes(a, b)?)
    } else {
        // Reading a pipe would wait for a writer, maybe for ever.
        true
    };
    if same { Ok(()) } else { Err(differs()) }
}

fn same_bytes(a: &Path, b: &Path) -> io::Result<bool> {
    const CHUNK: usize = 1 << 20;
    let (mut a, mut b) = (File::open(a)?, File::open(b)?);
    let (mut from_a, mut from_b) = (Vec::with_capacity(CHUNK), Vec::with_capacity(CHUNK));
    loop {
        from_a.clear();
        from_b.clear();
        Read::by_ref(&mut a).take(CHUNK as u64).read_to_end(&mut from_a)?;
        Read::by_ref(&mut b).take(CHUNK as u64).read_to_end(&mut from_b)?;
        if from_a != from_b {
            return Ok(false);
        }
        if from_a.is_empty() {
            return Ok(true);
        }
    }
}

/// Whether there is anything at this path, including a broken symlink. Fails when that
/// cannot be known, as in a folder that may not be searched.
fn exists(path: &Path) -> io::Result<bool> {
    match fs::symlink_metadata(path) {
        Ok(_) => Ok(true),
        Err(error) if error.kind() == ErrorKind::NotFound => Ok(false),
        Err(error) => Err(error),
    }
}

fn c_path(path: &Path) -> io::Result<CString> {
    Ok(CString::new(path.as_os_str().as_bytes())?)
}

// ---- Reports ----

pub fn bring_report(finished: &[Finished], destination: &Path) -> String {
    let mut lines = vec![format!("Destination: {}", tilde(destination))];
    for item in finished {
        let from = tilde(&item.from);
        lines.push(match &item.fate {
            Fate::Brought { to, renamed, problem } => {
                let done = if item.verb == Verb::Copy { "copied" } else { "moved" };
                let name = shown(&to.file_name().unwrap_or_default().to_string_lossy());
                let note = if *renamed { "  (renamed: that name was taken)" } else { "" };
                let problem = problem.as_ref().map(|text| format!("  ! {text}")).unwrap_or_default();
                format!("  {done}  {from}  ->  {name}{note}{problem}")
            }
            Fate::Skipped(reason) => format!("  skipped  {from}  ({reason})"),
            Fate::Failed(reason) => format!("  FAILED  {from}  ({reason})"),
        });
    }
    lines.join("\n")
}

/// Says what undoing would do, item by item.
pub fn undo_preview(entries: &[Entry]) -> String {
    let outcomes: Vec<_> = entries.iter().rev().map(|entry| (entry.clone(), check(entry))).collect();
    undo_lines(&outcomes, "would move back", "would move to the Trash", "would leave")
}

pub fn undo_report(outcomes: &[(Entry, Result<(), Refusal>)]) -> String {
    undo_lines(outcomes, "moved back", "moved to the Trash", "left")
}

/// Lists what was dropped from the history.
pub fn forget_report(entries: &[Entry]) -> String {
    entries.iter().map(|entry| format!("  left  {}", tilde(&entry.to))).collect::<Vec<_>>().join("\n")
}

fn undo_lines(outcomes: &[(Entry, Result<(), Refusal>)], back: &str, trashed: &str, left: &str) -> String {
    let line = |(entry, outcome): &(Entry, Result<(), Refusal>)| match (outcome, entry.verb) {
        (Ok(()), Verb::Move) => format!("  {back}  {}  ->  {}", tilde(&entry.to), tilde(&entry.from)),
        (Ok(()), Verb::Copy) => format!("  {trashed}  {}", tilde(&entry.to)),
        (Err(refusal), _) => format!("  {left}  {}  ({})", tilde(&entry.to), refusal.reason),
    };
    outcomes.iter().map(line).collect::<Vec<_>>().join("\n")
}

#[cfg(test)]
#[path = "ops_tests.rs"]
mod tests;
