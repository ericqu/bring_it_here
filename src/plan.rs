//! Works out what bringing the tray would do. Nothing here changes any file.

use crate::recent::tilde;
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
    let mut taken = HashSet::new();
    tray.iter()
        .map(|(from, verb)| Planned {
            from: from.clone(),
            verb: *verb,
            step: step(from, tray, destination, on_collision, &mut taken),
        })
        .collect()
}

fn step(
    from: &Path,
    tray: &[(PathBuf, Verb)],
    destination: &Path,
    on_collision: OnCollision,
    taken: &mut HashSet<String>,
) -> Step {
    let (Ok(meta), Some(name)) = (fs::symlink_metadata(from), from.file_name()) else {
        return Step::Skip("no longer exists".into());
    };
    let (real, destination) = (&real_path(from), &real_path(destination));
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
    if let Some((folder, _)) = tray.iter().find(|(other, _)| other != from && real.starts_with(real_path(other))) {
        return Step::Skip(format!("already inside {}", tilde(folder)));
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
    Step::Bring { to: destination.join(numbered(&name, meta.is_dir(), free)), renamed: true }
}

/// The first of `name 2`, `name 3`… that is free.
pub fn numbered(name: &str, is_dir: bool, mut free: impl FnMut(&str) -> bool) -> String {
    let (stem, extension) = split_name(name, is_dir);
    (2..)
        .map(|n| format!("{stem} {n}{extension}"))
        .find(|name| free(name))
        .expect("an unbounded range always has a free name")
}

/// The path without symlinks above the item. The item itself may be a symlink.
fn real_path(path: &Path) -> PathBuf {
    match (path.parent().map(Path::canonicalize), path.file_name()) {
        (Some(Ok(parent)), Some(name)) => parent.join(name),
        _ => path.to_path_buf(),
    }
}

/// `report.pdf` becomes `report` and `.pdf`. Plain folders have no extension.
fn split_name(name: &str, is_dir: bool) -> (&str, &str) {
    match name.rfind('.') {
        Some(dot) if dot > 0 && (!is_dir || name.ends_with(".app")) => name.split_at(dot),
        _ => (name, ""),
    }
}

pub fn dry_run_report(steps: &[Planned], destination: &Path) -> String {
    let mut lines = vec![format!("DRY RUN: nothing was changed. Destination: {}", tilde(destination))];
    for planned in steps {
        let from = tilde(&planned.from);
        lines.push(match &planned.step {
            Step::Bring { to, renamed } => {
                let name = to.file_name().unwrap_or_default().to_string_lossy();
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
    fn folder_names_keep_their_dots() {
        assert_eq!(split_name("v1.2", true), ("v1.2", ""));
        assert_eq!(split_name("Tool.app", true), ("Tool", ".app"));
        assert_eq!(split_name("a.tar.gz", false), ("a.tar", ".gz"));
        assert_eq!(split_name(".env", false), (".env", ""));
    }
}
