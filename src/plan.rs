//! Works out what bringing the tray would do. Nothing here changes any file.

use crate::recent::{is_bundle_name, shown, tilde};
use crate::settings::OnCollision;
use serde::{Deserialize, Serialize};
use std::collections::HashSet;
use std::fs;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum Verb {
    Copy,
    Move,
}

impl Verb {
    pub fn other(self) -> Self {
        match self {
            Self::Copy => Self::Move,
            Self::Move => Self::Copy,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Copy => "Copy",
            Self::Move => "Move",
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum Step {
    Bring { to: PathBuf, renamed: bool },
    Skip(String),
}

#[derive(Clone, Debug, PartialEq)]
pub struct Planned {
    pub from: PathBuf,
    pub verb: Verb,
    pub step: Step,
}

pub fn plan(tray: &[(PathBuf, Verb)], destination: &Path, on_collision: OnCollision) -> Vec<Planned> {
    let real: Vec<_> = tray.iter().map(|(from, _)| real_path(from)).collect();
    let destination = real_path(destination);
    let is_inside = |inner: usize, outer: usize| inner != outer && real[inner].starts_with(&real[outer]);
    let mut taken = HashSet::new();
    let mut steps: Vec<Option<Step>> = vec![None; tray.len()];
    for ix in 0..tray.len() {
        // Folders before what is inside them, which they cover only if they are brought.
        let mut next: Vec<_> = (0..tray.len()).filter(|other| is_inside(ix, *other)).collect();
        next.sort_by_key(|other| real[*other].components().count());
        next.push(ix);
        for ix in next {
            if steps[ix].is_none() {
                let mut brought = (0..tray.len()).filter(|other| matches!(steps[*other], Some(Step::Bring { .. })));
                steps[ix] = Some(match brought.find(|other| is_inside(ix, *other)) {
                    Some(folder) => Step::Skip(format!("already inside {}", tilde(&tray[folder].0))),
                    None => step(&tray[ix].0, &real[ix], &destination, on_collision, &mut taken),
                });
            }
        }
    }
    let planned = |((from, verb), step): (&(PathBuf, Verb), Option<Step>)| {
        Some(Planned { from: from.clone(), verb: *verb, step: step? })
    };
    tray.iter().zip(steps).filter_map(planned).collect()
}

fn step(
    from: &Path,
    real: &Path,
    destination: &Path,
    on_collision: OnCollision,
    taken: &mut HashSet<String>,
) -> Step {
    let (Ok(meta), Some(name)) = (fs::symlink_metadata(from), from.file_name()) else {
        return Step::Skip("no longer exists".into());
    };
    // A folder can have two paths, such as `/System/Volumes/Data/Users/…` for
    // `/Users/…`, so the folders themselves are compared too.
    let same = |a: &Path, b: &fs::Metadata| fs::metadata(a).is_ok_and(|a| (a.dev(), a.ino()) == (b.dev(), b.ino()));
    if destination.starts_with(real) || destination.ancestors().any(|folder| same(folder, &meta)) {
        return Step::Skip("contains the destination".into());
    }
    let parent = from.parent().and_then(|parent| fs::metadata(parent).ok());
    if real.parent() == Some(destination) || parent.is_some_and(|parent| same(destination, &parent)) {
        return Step::Skip("already here".into());
    }
    let is_drive = |parent: &Path| fs::metadata(parent).is_ok_and(|parent| parent.dev() != meta.dev());
    if meta.is_dir() && real.parent().is_none_or(is_drive) {
        return Step::Skip("is a whole drive".into());
    }
    // macOS volumes usually ignore case, so names that differ only by case collide.
    let mut free = |name: &str| {
        fs::symlink_metadata(destination.join(name)).is_err() && taken.insert(name.to_lowercase())
    };
    let name = name.to_string_lossy();
    if free(&name) {
        return Step::Bring { to: destination.join(&*name), renamed: false };
    }
    if on_collision == OnCollision::Skip {
        return Step::Skip("that name is taken".into());
    }
    match numbered(&name, meta.is_dir(), free) {
        Some(name) => Step::Bring { to: destination.join(name), renamed: true },
        None => Step::Skip("no free name was found".into()),
    }
}

/// The first of `name 2`, `name 3`… that is free. A name that would get too long loses
/// the end of its stem. `None` after thousands of taken names.
pub fn numbered(name: &str, is_dir: bool, mut free: impl FnMut(&str) -> bool) -> Option<String> {
    /// In UTF-16 units, on the drives that macOS can format.
    const LONGEST: usize = 255;
    let (stem, extension) = split_name(name, is_dir);
    (2..10_000)
        .map(|n| {
            let end = format!(" {n}{extension}");
            let mut left = LONGEST.saturating_sub(end.encode_utf16().count());
            let fits = |char: &char| left.checked_sub(char.len_utf16()).map(|rest| left = rest).is_some();
            stem.chars().take_while(fits).collect::<String>() + &end
        })
        .find(|name| free(name))
}

/// The path without symlinks above the item. The item itself may be a symlink.
fn real_path(path: &Path) -> PathBuf {
    match (path.parent().map(Path::canonicalize), path.file_name()) {
        (Some(Ok(parent)), Some(name)) => parent.join(name),
        _ => path.to_path_buf(),
    }
}

/// `report.pdf` becomes `report` and `.pdf`. Of the folders, only bundles such as
/// `Tool.app` have an extension.
fn split_name(name: &str, is_dir: bool) -> (&str, &str) {
    match name.rfind('.') {
        Some(dot) if dot > 0 && (!is_dir || is_bundle_name(Path::new(name))) => name.split_at(dot),
        _ => (name, ""),
    }
}

pub fn dry_run_report(steps: &[Planned], destination: &Path) -> String {
    let mut lines = vec![format!("DRY RUN: nothing was changed. Destination: {}", tilde(destination))];
    for planned in steps {
        let from = tilde(&planned.from);
        lines.push(match &planned.step {
            Step::Bring { to, renamed } => {
                let name = shown(&to.file_name().unwrap_or_default().to_string_lossy());
                let note = if *renamed { "  (renamed: that name is taken)" } else { "" };
                format!("  would {}  {from}  ->  {name}{note}", planned.verb.label().to_lowercase())
            }
            Step::Skip(reason) => format!("  would skip  {from}  ({reason})"),
        });
    }
    lines.join("\n")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn touch(path: &Path) -> PathBuf {
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, "x").unwrap();
        path.to_path_buf()
    }

    fn renamed_to(step: &Step) -> &str {
        match step {
            Step::Bring { to, renamed: true } => to.file_name().unwrap().to_str().unwrap(),
            other => panic!("expected a rename, got {other:?}"),
        }
    }

    #[test]
    fn collisions_are_renamed_against_disk_and_tray() {
        let root = tempfile::tempdir().unwrap();
        let here = root.path().join("here");
        touch(&here.join("a.pdf"));
        let one = touch(&root.path().join("one/a.pdf"));
        let two = touch(&root.path().join("two/A.pdf"));
        let tray = [(one, Verb::Copy), (two, Verb::Move)];
        let steps = plan(&tray, &here, OnCollision::Rename);
        assert_eq!(renamed_to(&steps[0].step), "a 2.pdf");
        assert_eq!(renamed_to(&steps[1].step), "A 3.pdf");
        let steps = plan(&tray, &here, OnCollision::Skip);
        assert!(steps.iter().all(|planned| matches!(planned.step, Step::Skip(_))));
    }

    #[test]
    fn unsafe_or_pointless_items_are_skipped() {
        let root = tempfile::tempdir().unwrap();
        let here = root.path().join("project/here");
        let local = touch(&here.join("local.txt"));
        let folder = root.path().join("folder");
        let inside = touch(&folder.join("inside.txt"));
        let tray = [
            (root.path().join("project"), Verb::Move),
            (local, Verb::Copy),
            (folder, Verb::Copy),
            (inside, Verb::Move),
            (root.path().join("gone"), Verb::Copy),
        ];
        let steps = plan(&tray, &here, OnCollision::Rename);
        let skipped: Vec<_> = steps.iter().map(|p| matches!(p.step, Step::Skip(_))).collect();
        assert_eq!(skipped, [true, true, false, true, true]);
    }

    #[test]
    fn a_folder_covers_what_is_inside_only_if_it_is_brought() {
        let root = tempfile::tempdir().unwrap();
        let here = root.path().join("here");
        touch(&here.join("folder/other.txt"));
        let inside = touch(&root.path().join("folder/inside.txt"));
        // The order of choosing does not matter.
        let tray = [(inside, Verb::Copy), (root.path().join("folder"), Verb::Copy)];
        let skipped = |on_collision| {
            let steps = plan(&tray, &here, on_collision);
            steps.iter().map(|planned| matches!(planned.step, Step::Skip(_))).collect::<Vec<_>>()
        };
        assert_eq!(skipped(OnCollision::Rename), [true, false], "the renamed folder brings it");
        assert_eq!(skipped(OnCollision::Skip), [false, true], "the folder is left, so the file goes alone");
    }

    #[test]
    fn numbered_names_fit_and_the_search_for_one_ends() {
        for letter in ["a", "数", "😀"] {
            let name = format!("{}.pdf", letter.repeat(251 / letter.encode_utf16().count()));
            let free = numbered(&name, false, |name| !name.contains(" 2.")).unwrap();
            assert!(free.ends_with(" 3.pdf") && (254..=255).contains(&free.encode_utf16().count()), "{free}");
        }
        assert_eq!(numbered("a.txt", false, |_| false), None);
    }

    #[test]
    fn folder_names_keep_their_dots() {
        assert_eq!(split_name("v1.2", true), ("v1.2", ""));
        assert_eq!(split_name("Tool.app", true), ("Tool", ".app"));
        assert_eq!(split_name("Song.logicx", true), ("Song", ".logicx"));
        assert_eq!(split_name("a.tar.gz", false), ("a.tar", ".gz"));
        assert_eq!(split_name(".env", false), (".env", ""));
    }
}
