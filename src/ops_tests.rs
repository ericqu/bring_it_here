use super::*;
use crate::plan::plan;
use std::os::unix::fs::{PermissionsExt, symlink};
use std::process::Command;
use tempfile::TempDir;

/// Folders `there` and `here`, a history, and a stand-in for the Trash.
struct World {
    root: TempDir,
    operator: Operator,
}

impl World {
    fn new() -> Self {
        let root = tempfile::tempdir().unwrap();
        for folder in ["there", "here"] {
            fs::create_dir(root.path().join(folder)).unwrap();
        }
        let operator = Operator {
            history: root.path().join("support/history.jsonl"),
            // Beside the item, so that a test can look for it.
            trash: |path| fs::rename(path, path.with_extension("trashed")),
        };
        Self { root, operator }
    }

    fn path(&self, path: &str) -> PathBuf {
        self.root.path().canonicalize().unwrap().join(path)
    }

    fn write(&self, path: &str, text: &str) -> PathBuf {
        let path = self.path(path);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(&path, text).unwrap();
        path
    }

    fn read(&self, path: &str) -> String {
        fs::read_to_string(self.path(path)).unwrap()
    }

    fn bring_to(&self, here: &Path, items: &[(&Path, Verb)], on_collision: OnCollision) -> Vec<Fate> {
        let tray: Vec<_> = items.iter().map(|(path, verb)| (path.to_path_buf(), *verb)).collect();
        let planned = plan(&tray, here, on_collision);
        let finished = self.operator.bring(&planned, on_collision, &AtomicBool::new(false), |_| {});
        finished.into_iter().map(|item| item.fate).collect()
    }

    fn bring(&self, items: &[(&Path, Verb)]) -> Vec<Fate> {
        self.bring_to(&self.path("here"), items, OnCollision::Rename)
    }

    fn names(&self, folder: &str) -> Vec<String> {
        let mut names: Vec<_> = fs::read_dir(self.path(folder))
            .unwrap()
            .map(|entry| entry.unwrap().file_name().into_string().unwrap())
            .collect();
        names.sort();
        names
    }
}

fn assert_clean(fates: &[Fate]) {
    for fate in fates {
        assert!(matches!(fate, Fate::Brought { problem: None, .. }), "{fate:?}");
    }
}

fn xattr(path: &Path) -> String {
    let output = Command::new("/usr/bin/xattr").args(["-p", "bring.test"]).arg(path).output().unwrap();
    String::from_utf8(output.stdout).unwrap()
}

/// A folder with a bit of everything that a copy could lose.
fn rich_folder(world: &World) -> PathBuf {
    let script = world.write("there/project/bin/run.sh", "#!/bin/sh");
    fs::set_permissions(&script, fs::Permissions::from_mode(0o750)).unwrap();
    let old = UNIX_EPOCH + std::time::Duration::new(1_000_000_000, 0);
    File::options().write(true).open(&script).unwrap().set_modified(old).unwrap();
    assert!(Command::new("/usr/bin/xattr").args(["-w", "bring.test", "kept"]).arg(&script).status().unwrap().success());
    symlink("bin/run.sh", world.path("there/project/link")).unwrap();
    symlink("nowhere", world.path("there/project/broken")).unwrap();
    fs::create_dir(world.path("there/project/empty")).unwrap();
    world.write("there/project/.hidden", "h");
    world.path("there/project")
}

fn assert_rich(folder: &Path) {
    let script = folder.join("bin/run.sh");
    let meta = fs::metadata(&script).unwrap();
    assert_eq!(fs::read_to_string(&script).unwrap(), "#!/bin/sh");
    assert_eq!((meta.mode() & 0o777, meta.mtime()), (0o750, 1_000_000_000));
    assert_eq!(xattr(&script).trim(), "kept");
    assert_eq!(fs::read_link(folder.join("link")).unwrap(), Path::new("bin/run.sh"));
    assert_eq!(fs::read_link(folder.join("broken")).unwrap(), Path::new("nowhere"));
    assert!(folder.join("empty").is_dir());
    assert_eq!(fs::read_to_string(folder.join(".hidden")).unwrap(), "h");
}

#[test]
fn copy_keeps_everything_and_undo_trashes_the_copy() {
    let world = World::new();
    let project = rich_folder(&world);
    assert_clean(&world.bring(&[(&project, Verb::Copy)]));
    assert_rich(&project);
    assert_rich(&world.path("here/project"));
    assert_eq!(world.names("here"), ["project"], "no staging folder may remain");
    // Finder looking at the folder does not count as a change.
    world.write("here/project/.DS_Store", "finder");
    assert!(world.operator.undo().iter().all(|(_, outcome)| outcome.is_ok()));
    assert_eq!(world.names("here"), ["project.trashed"]);
    assert_rich(&project);
}

#[test]
fn move_and_undo_put_everything_back() {
    let world = World::new();
    let project = rich_folder(&world);
    let note = world.write("there/note.txt", "note");
    assert_clean(&world.bring(&[(&project, Verb::Move), (&note, Verb::Move)]));
    assert_eq!((world.names("there").len(), world.names("here").len()), (0, 2));
    assert_rich(&world.path("here/project"));
    assert_eq!(world.operator.undo().len(), 2);
    assert_rich(&project);
    assert_eq!((world.read("there/note.txt").as_str(), world.names("here").len()), ("note", 0));
    assert!(world.operator.last_run().is_empty());
}

#[test]
fn nothing_is_ever_overwritten() {
    let world = World::new();
    world.write("here/a.txt", "mine");
    let copied = world.write("there/a.txt", "one");
    let moved = world.write("there/sub/a.txt", "two");
    assert_clean(&world.bring(&[(&copied, Verb::Copy), (&moved, Verb::Move)]));
    assert_eq!([world.read("here/a.txt"), world.read("here/a 2.txt"), world.read("here/a 3.txt")], ["mine", "one", "two"]);
}

#[test]
fn a_name_taken_after_the_plan_is_not_overwritten() {
    for verb in [Verb::Copy, Verb::Move] {
        for on_collision in [OnCollision::Rename, OnCollision::Skip] {
            let world = World::new();
            let source = world.write("there/a.txt", "new");
            let planned = plan(&[(source.clone(), verb)], &world.path("here"), on_collision);
            assert!(matches!(planned[0].step, Step::Bring { renamed: false, .. }));
            world.write("here/a.txt", "sneaked in");
            let finished = world.operator.bring(&planned, on_collision, &AtomicBool::new(false), |_| {});
            assert_eq!(world.read("here/a.txt"), "sneaked in");
            if on_collision == OnCollision::Rename {
                assert_eq!(world.read("here/a 2.txt"), "new");
            } else {
                assert!(matches!(finished[0].fate, Fate::Skipped(_)));
                assert_eq!((world.read("there/a.txt").as_str(), world.names("here").len()), ("new", 1));
            }
        }
    }
}

#[test]
fn a_failure_leaves_the_original_and_the_rest_goes_on() {
    let world = World::new();
    // A folder with a file that cannot be read cannot be copied whole.
    let folder = world.path("there/folder");
    let secret = world.write("there/folder/secret", "s");
    world.write("there/folder/plain", "p");
    fs::set_permissions(&secret, fs::Permissions::from_mode(0o000)).unwrap();
    let fine = world.write("there/fine.txt", "fine");
    let fates = world.bring(&[(&folder, Verb::Copy), (&fine, Verb::Copy)]);
    fs::set_permissions(&secret, fs::Permissions::from_mode(0o600)).unwrap();
    // A clone does not read the file, so macOS may manage it. Either way, never half.
    match &fates[0] {
        Fate::Failed(_) => assert_eq!(world.names("here"), ["fine.txt"]),
        _ => assert_eq!(world.names("here/folder"), ["plain", "secret"]),
    }
    assert_clean(&fates[1..]);
    assert_eq!(world.names("there/folder"), ["plain", "secret"]);

    let locked = world.path("locked");
    fs::create_dir(&locked).unwrap();
    fs::set_permissions(&locked, fs::Permissions::from_mode(0o500)).unwrap();
    for verb in [Verb::Copy, Verb::Move] {
        let fates = world.bring_to(&locked, &[(&fine, verb)], OnCollision::Rename);
        assert!(matches!(fates[0], Fate::Failed(_)), "{fates:?}");
        assert_eq!(world.read("there/fine.txt"), "fine");
    }
}

#[test]
fn without_a_history_nothing_starts() {
    let world = World::new();
    let source = world.write("there/a.txt", "a");
    world.write("support", "a file where the folder should be");
    assert!(matches!(world.bring(&[(&source, Verb::Move)])[0], Fate::Failed(_)));
    assert_eq!((world.names("there").len(), world.names("here").len()), (1, 0));
}

#[test]
fn undo_leaves_what_has_changed() {
    let world = World::new();
    let (copied, moved, taken) =
        (world.write("there/c.txt", "c"), world.write("there/m.txt", "m"), world.write("there/t.txt", "t"));
    world.bring(&[(&copied, Verb::Copy), (&moved, Verb::Move), (&taken, Verb::Move)]);
    world.write("here/c.txt", "edited by hand");
    world.write("there/t.txt", "new one");
    let outcomes = world.operator.undo();
    let refused: Vec<_> = outcomes.iter().map(|(_, outcome)| outcome.is_err()).collect();
    assert_eq!(refused, [true, false, true], "latest first: {outcomes:?}");
    assert_eq!(world.read("here/c.txt"), "edited by hand");
    assert_eq!((world.read("there/m.txt").as_str(), world.read("there/t.txt").as_str()), ("m", "new one"));
    assert_eq!(world.read("here/t.txt"), "t");
    // Only the one whose place was taken can be tried again, once the place is free.
    fs::remove_file(world.path("there/t.txt")).unwrap();
    assert_eq!(world.operator.undo().len(), 1);
    assert_eq!(world.read("there/t.txt"), "t");
}

#[test]
fn a_run_that_cannot_be_undone_does_not_block_the_one_before() {
    let world = World::new();
    let (first, second) = (world.write("there/1.txt", "1"), world.write("there/2.txt", "2"));
    world.bring(&[(&first, Verb::Move)]);
    // The folder it was brought to is deleted: nothing will ever bring it back.
    fs::create_dir(world.path("gone")).unwrap();
    assert_clean(&world.bring_to(&world.path("gone"), &[(&second, Verb::Copy)], OnCollision::Rename));
    fs::remove_dir_all(world.path("gone")).unwrap();
    assert!(matches!(&world.operator.undo()[0].1, Err(refusal) if !refusal.try_again));
    assert!(world.operator.undo()[0].1.is_ok());
    assert_eq!(world.read("there/1.txt"), "1");

    // One that may still be undone stays until it is dropped, and its files stay too.
    world.bring(&[(&first, Verb::Move)]);
    world.bring(&[(&second, Verb::Move)]);
    world.write("there/2.txt", "in the way");
    assert!(matches!(&world.operator.undo()[0].1, Err(refusal) if refusal.try_again));
    assert_eq!(world.operator.forget_last().unwrap().len(), 1);
    assert_eq!((world.read("here/2.txt").as_str(), world.read("there/2.txt").as_str()), ("2", "in the way"));
    assert!(world.operator.undo()[0].1.is_ok());
    assert!(world.operator.forget_last().unwrap().is_empty());
}

#[test]
fn only_a_missing_drive_may_come_back() {
    assert!(is_on_missing_drive(Path::new("/Volumes/bring-no-such-drive/folder/a.txt")));
    assert!(!is_on_missing_drive(Path::new("/Users/nobody/folder/a.txt")));
}

#[test]
fn undo_goes_back_one_run_at_a_time() {
    let world = World::new();
    let (first, second) = (world.write("there/1.txt", "1"), world.write("there/2.txt", "2"));
    world.bring(&[(&first, Verb::Move)]);
    world.bring(&[(&second, Verb::Move)]);
    world.operator.undo();
    assert_eq!((world.names("there"), world.names("here")), (vec!["2.txt".into()], vec!["1.txt".into()]));
    world.operator.undo();
    assert_eq!(world.names("there").len(), 2);
    assert!(world.operator.undo().is_empty());
}

#[test]
fn stopping_finishes_the_current_item_only() {
    let world = World::new();
    let (first, second) = (world.write("there/1.txt", "1"), world.write("there/2.txt", "2"));
    let planned = plan(&[(first, Verb::Move), (second, Verb::Move)], &world.path("here"), OnCollision::Rename);
    let stop = AtomicBool::new(false);
    let finished = world.operator.bring(&planned, OnCollision::Rename, &stop, |_| stop.store(true, Ordering::Relaxed));
    assert_eq!((finished.len(), world.names("there").len(), world.names("here").len()), (1, 1, 1));
}

#[test]
fn symlinks_cannot_hide_that_a_folder_contains_the_destination() {
    let world = World::new();
    let inner = world.path("there/outer/inner");
    fs::create_dir_all(&inner).unwrap();
    symlink(world.path("there"), world.path("alias")).unwrap();
    let fates = world.bring_to(&inner, &[(&world.path("alias/outer"), Verb::Move)], OnCollision::Rename);
    assert!(matches!(&fates[0], Fate::Skipped(_)), "{fates:?}");
}

#[test]
fn compare_notices_any_difference() {
    let world = World::new();
    let a = rich_folder(&world);
    let staged = Staged::copy(&a, &world.path("here/project")).unwrap();
    let b = &staged.item;
    compare(&a, b, Depth::Contents).unwrap();
    fs::write(b.join(".hidden"), "x").unwrap();
    compare(&a, b, Depth::Sizes).unwrap();
    assert!(compare(&a, b, Depth::Contents).is_err());
    fs::write(b.join(".hidden"), "h").unwrap();
    fs::remove_dir(b.join("empty")).unwrap();
    assert!(compare(&a, b, Depth::Sizes).is_err());
}

/// A small real drive, detached at the end.
struct Drive {
    mount: PathBuf,
}

impl Drive {
    fn new(world: &World, format: &str, megabytes: u32) -> Self {
        let image = world.path(&format!("{}.dmg", format.replace(' ', "-")));
        let mount = world.path(&format!("drive-{}", format.replace(' ', "-")));
        fs::create_dir(&mount).unwrap();
        let run = |args: &[&str]| {
            let output = Command::new("/usr/bin/hdiutil").args(args).output().unwrap();
            assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
        };
        let (image, size) = (image.to_str().unwrap(), format!("{megabytes}m"));
        run(&["create", "-quiet", "-size", &size, "-fs", format, "-volname", "BringTest", image]);
        run(&["attach", "-quiet", "-nobrowse", "-mountpoint", mount.to_str().unwrap(), image]);
        Self { mount }
    }
}

impl Drop for Drive {
    fn drop(&mut self) {
        let _ = Command::new("/usr/bin/hdiutil").args(["detach", "-quiet", "-force"]).arg(&self.mount).status();
    }
}

fn to_and_from_a_drive(format: &str) {
    let world = World::new();
    let drive = Drive::new(&world, format, 40);
    let a = world.write("there/a.bin", &"0123456789".repeat(200_000));
    let project = rich_folder(&world);
    let is_apfs = format == "APFS";

    // To the drive, by moving, onto a name that is taken.
    fs::write(drive.mount.join("a.bin"), "mine").unwrap();
    assert_clean(&world.bring_to(&drive.mount, &[(&a, Verb::Move)], OnCollision::Rename));
    assert!(!a.exists());
    assert_eq!(fs::read_to_string(drive.mount.join("a.bin")).unwrap(), "mine");
    assert_eq!(fs::metadata(drive.mount.join("a 2.bin")).unwrap().len(), 2_000_000);
    // And back, by undoing.
    let outcomes = world.operator.undo();
    assert!(outcomes.iter().all(|(_, outcome)| outcome.is_ok()), "{format}: {outcomes:?}");
    assert_eq!(fs::metadata(&a).unwrap().len(), 2_000_000);
    assert!(!drive.mount.join("a 2.bin").exists());

    // A folder there and back. Only drives formatted for macOS keep every detail.
    if is_apfs {
        assert_clean(&world.bring_to(&drive.mount, &[(&project, Verb::Move)], OnCollision::Rename));
        assert!(!project.exists());
        assert_rich(&drive.mount.join("project"));
        assert!(world.operator.undo().iter().all(|(_, outcome)| outcome.is_ok()));
        assert_rich(&project);
    }

    // Downloads carry a tag, which such drives keep in an extra `._name` file.
    let tagged = world.write("there/downloads/tagged.txt", "tagged");
    let status = Command::new("/usr/bin/xattr").args(["-w", "bring.test", "kept"]).arg(&tagged).status();
    assert!(status.unwrap().success());
    let downloads = world.path("there/downloads");
    assert_clean(&world.bring_to(&drive.mount, &[(&downloads, Verb::Move)], OnCollision::Rename));
    assert!(!downloads.exists());
    let outcomes = world.operator.undo();
    assert!(outcomes.iter().all(|(_, outcome)| outcome.is_ok()), "{format}: {outcomes:?}");
    assert_eq!((fs::read_to_string(&tagged).unwrap().as_str(), xattr(&tagged).trim()), ("tagged", "kept"));
    // That extra file comes back too, hidden. It is left alone: deleting is not our business.
    let mut names = world.names("there/downloads");
    names.retain(|name| is_apfs || name != "._tagged.txt");
    assert_eq!(names, ["tagged.txt"]);

    // Too big: it fails, the original is untouched and nothing is left behind.
    let big = world.write("there/big.bin", &"0123456789".repeat(6_000_000));
    let before = fs::read_dir(&drive.mount).unwrap().count();
    for verb in [Verb::Copy, Verb::Move] {
        let fates = world.bring_to(&drive.mount, &[(&big, verb)], OnCollision::Rename);
        assert!(matches!(fates[0], Fate::Failed(_)), "{format}: {fates:?}");
        assert_eq!(fs::metadata(&big).unwrap().len(), 60_000_000);
        assert_eq!(fs::read_dir(&drive.mount).unwrap().count(), before);
    }
    // The drive itself is not something to bring.
    let fates = world.bring(&[(&drive.mount, Verb::Move)]);
    assert!(matches!(&fates[0], Fate::Skipped(_)), "{fates:?}");
}

#[test]
#[ignore = "attaches a disk image"]
fn between_drives_apfs() {
    to_and_from_a_drive("APFS");
}

#[test]
#[ignore = "attaches a disk image"]
fn between_drives_exfat() {
    to_and_from_a_drive("ExFAT");
}

#[test]
#[ignore = "attaches a disk image"]
fn between_drives_fat() {
    to_and_from_a_drive("MS-DOS FAT32");
}

#[test]
#[ignore = "uses the real Trash, then removes its own file from it"]
fn the_real_trash_keeps_the_file() {
    let name = format!("bring-trash-test-{}.txt", std::process::id());
    let file = home().join(&name);
    fs::write(&file, "bring test").unwrap();
    let trashed = trash(&file).unwrap().expect("the Trash says where the file is");
    assert!(!file.exists());
    assert_eq!(fs::read_to_string(&trashed).unwrap(), "bring test");
    fs::remove_file(trashed).unwrap();
}

// ---- Cases found in the issues of uutils `cp` and `mv` ----

/// Some mistakes show up as a hang rather than an error.
fn within_seconds<T: Send + 'static>(seconds: u64, work: impl FnOnce() -> T + Send + 'static) -> T {
    let (send, receive) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let _ = send.send(work());
    });
    receive.recv_timeout(std::time::Duration::from_secs(seconds)).expect("still running: it hangs")
}

fn run(program: &str, args: &[&str], path: &Path) {
    assert!(Command::new(program).args(args).arg(path).status().unwrap().success(), "{program} {args:?}");
}

#[test]
fn a_symlink_is_brought_as_a_symlink() {
    let world = World::new();
    world.write("there/folder/inside.txt", "i");
    let links = [("to-file", "folder/inside.txt"), ("to-folder", "folder"), ("broken", "nowhere")];
    for (name, target) in links {
        symlink(target, world.path(&format!("there/{name}"))).unwrap();
        let fates = world.bring(&[(&world.path(&format!("there/{name}")), Verb::Copy)]);
        assert_clean(&fates);
        assert_eq!(fs::read_link(world.path(&format!("here/{name}"))).unwrap(), Path::new(target), "{name}");
    }
}

/// A folder with a named pipe, which `copyfile` cannot copy, and nothing can read
/// without a writer.
fn folder_with_a_pipe(world: &World) -> PathBuf {
    world.write("there/live/plain.txt", "p");
    let pipe = c_path(&world.path("there/live/pipe")).unwrap();
    // SAFETY: a valid C string.
    assert_eq!(unsafe { libc::mkfifo(pipe.as_ptr(), 0o600) }, 0);
    world.path("there/live")
}

#[test]
fn pipes_and_sockets_fail_clearly_without_hanging() {
    let world = World::new();
    let live = folder_with_a_pipe(&world);
    drop(std::os::unix::net::UnixListener::bind(live.join("socket")).unwrap());
    let (world, fates) = within_seconds(10, move || {
        let fates = world.bring(&[(&world.path("there/live"), Verb::Copy)]);
        (world, fates)
    });
    assert!(matches!(&fates[0], Fate::Failed(reason) if reason.contains("pipe or socket")), "{fates:?}");
    assert_eq!((world.names("there/live"), world.names("here").len()), (vec!["pipe".into(), "plain.txt".into(), "socket".into()], 0));
    // Comparing never opens one.
    let a = world.path("there/live/pipe");
    within_seconds(10, move || compare(&a, &a, Depth::Contents).unwrap());
}

#[test]
fn folder_details_are_kept() {
    let world = World::new();
    world.write("there/folder/private/file.txt", "f");
    let (folder, private) = (world.path("there/folder"), world.path("there/folder/private"));
    fs::set_permissions(&private, fs::Permissions::from_mode(0o700)).unwrap();
    run("/bin/chmod", &["+a", "everyone deny delete"], &private);
    for path in [&private, &folder] {
        run("/usr/bin/touch", &["-t", "200101021230"], path);
    }
    assert_clean(&world.bring(&[(&folder, Verb::Copy)]));
    let acl = |path: &Path| {
        let out = Command::new("/bin/ls").arg("-led").arg(path).output().unwrap().stdout;
        String::from_utf8(out).unwrap().lines().skip(1).collect::<Vec<_>>().join("\n")
    };
    for (a, b) in [(&folder, &world.path("here/folder")), (&private, &world.path("here/folder/private"))] {
        let (meta_a, meta_b) = (fs::metadata(a).unwrap(), fs::metadata(b).unwrap());
        assert_eq!(meta_a.mode(), meta_b.mode(), "{b:?}");
        assert_eq!(meta_a.mtime(), meta_b.mtime(), "mtime of {b:?}");
        assert_eq!(acl(a), acl(b), "ACL of {b:?}");
    }
    assert!(acl(&world.path("here/folder/private")).contains("deny delete"));
}

#[test]
fn the_copy_is_private_until_it_is_in_place() {
    let world = World::new();
    let a = world.write("there/a.txt", "a");
    let staged = Staged::copy(&a, &world.path("here/a.txt")).unwrap();
    assert_eq!(fs::metadata(&staged.folder).unwrap().mode() & 0o777, 0o700);
}

#[test]
fn another_path_to_the_same_folder_is_recognised() {
    // On macOS the home folder can also be reached through the data volume.
    let data_volume = |path: &Path| Path::new("/System/Volumes/Data").join(path.strip_prefix("/").unwrap());
    let world = World::new();
    if !data_volume(&world.path("here")).is_dir() {
        return eprintln!("no data volume on this machine");
    }
    let local = world.write("here/a.txt", "a");
    fs::create_dir_all(world.path("there/outer/inner")).unwrap();
    let world = within_seconds(20, move || {
        for verb in [Verb::Copy, Verb::Move] {
            let here = data_volume(&world.path("here"));
            let fates = world.bring_to(&here, &[(&local, verb)], OnCollision::Rename);
            assert!(matches!(&fates[0], Fate::Skipped(_)), "already here: {fates:?}");
            let inner = data_volume(&world.path("there/outer/inner"));
            let fates = world.bring_to(&inner, &[(&world.path("there/outer"), verb)], OnCollision::Rename);
            assert!(matches!(&fates[0], Fate::Skipped(_)), "contains it: {fates:?}");
        }
        world
    });
    assert_eq!((world.names("here"), world.names("there/outer/inner").len()), (vec!["a.txt".into()], 0));
}

/// Folders that keep their original from being removed: a moved item must then stay
/// whole where it was, rather than be half removed.
fn hard_to_remove(world: &World) -> [PathBuf; 2] {
    let locked = world.write("there/locked/locked.txt", "Locked in Finder");
    run("/usr/bin/chflags", &["uchg"], &locked);
    world.write("there/read-only/inner/file.txt", "f");
    world.write("there/read-only/z.txt", "z");
    fs::set_permissions(world.path("there/read-only/inner"), fs::Permissions::from_mode(0o555)).unwrap();
    [world.path("there/locked"), world.path("there/read-only")]
}

fn make_removable(world: &World) {
    run("/usr/bin/chflags", &["-R", "nouchg"], world.root.path());
    run("/bin/chmod", &["-R", "u+w"], world.root.path());
}

#[test]
#[ignore = "attaches a disk image"]
fn a_move_to_another_drive_never_half_removes_the_original() {
    let world = World::new();
    let drive = Drive::new(&world, "APFS", 20);
    for (folder, why) in hard_to_remove(&world).into_iter().zip(["is locked", "is read-only"]) {
        let before = fingerprint(&folder).unwrap();
        let fates = world.bring_to(&drive.mount, &[(&folder, Verb::Move)], OnCollision::Rename);
        assert!(matches!(&fates[0], Fate::Failed(reason) if reason.contains(why)), "{fates:?}");
        assert_eq!(fingerprint(&folder).unwrap(), before, "{folder:?} must stay whole");
        let left = fs::read_dir(&drive.mount).unwrap().flatten().filter(|entry| entry.file_name() != ".fseventsd");
        assert_eq!(left.count(), 0, "nothing is left on the drive");
        // On the same drive it is one rename, so nothing needs removing.
        assert_clean(&world.bring(&[(&folder, Verb::Move)]));
    }
    make_removable(&world);
    drop(drive);
}

#[test]
#[ignore = "attaches a disk image"]
fn a_pipe_moved_to_another_drive_fails_clearly_without_hanging() {
    let world = World::new();
    let drive = Drive::new(&world, "APFS", 20);
    folder_with_a_pipe(&world);
    let mount = drive.mount.clone();
    let (world, fates) = within_seconds(10, move || {
        let fates = world.bring_to(&mount, &[(&world.path("there/live"), Verb::Move)], OnCollision::Rename);
        (world, fates)
    });
    assert!(matches!(&fates[0], Fate::Failed(reason) if reason.contains("pipe or socket")), "{fates:?}");
    assert_eq!(world.names("there/live"), ["pipe", "plain.txt"]);
    drop(drive);
}

#[test]
#[ignore = "attaches a disk image"]
fn an_original_that_changes_during_a_move_is_kept_and_undo_trashes_the_copy() {
    let world = World::new();
    let drive = Drive::new(&world, "APFS", 20);
    world.write("there/folder/a.txt", "a");
    let folder = world.path("there/folder");
    BEFORE_REMOVING.set(Some(|original| fs::write(original.join("new.txt"), "written meanwhile").unwrap()));
    let planned = plan(&[(folder.clone(), Verb::Move)], &drive.mount, OnCollision::Rename);
    let finished = world.operator.bring(&planned, OnCollision::Rename, &AtomicBool::new(false), |_| {});
    BEFORE_REMOVING.set(None);
    let Fate::Brought { problem: Some(problem), .. } = &finished[0].fate else { panic!("{finished:?}") };
    assert!(problem.contains("changed meanwhile"), "{problem}");
    assert_eq!(world.names("there/folder"), ["a.txt", "new.txt"]);
    // It counts as a copy, so undo trashes it and leaves the original alone.
    assert_eq!((finished[0].verb, world.operator.last_run()[0].verb), (Verb::Copy, Verb::Copy));
    assert!(bring_report(&finished, &drive.mount).contains("copied"));
    assert!(world.operator.undo().iter().all(|(_, outcome)| outcome.is_ok()));
    assert!(!drive.mount.join("folder").exists() && drive.mount.join("folder.trashed").is_dir());
    assert_eq!(world.names("there/folder"), ["a.txt", "new.txt"]);
}

// ---- Cases found in the review before the first release ----

#[test]
fn a_long_name_that_is_taken_is_shortened() {
    for verb in [Verb::Copy, Verb::Move] {
        let name = format!("{}.pdf", "é".repeat(250));
        let world = World::new();
        let source = world.write(&format!("there/{name}"), "new");
        // Taken only after the plan was made, so that bringing has to find the name.
        let planned = plan(&[(source, verb)], &world.path("here"), OnCollision::Rename);
        world.write(&format!("here/{name}"), "mine");
        let (world, finished) = within_seconds(10, move || {
            let finished = world.operator.bring(&planned, OnCollision::Rename, &AtomicBool::new(false), |_| {});
            (world, finished)
        });
        let Fate::Brought { to, renamed: true, problem: None } = &finished[0].fate else { panic!("{finished:?}") };
        assert!(to.to_str().unwrap().ends_with("é 2.pdf"));
        assert_eq!((fs::read_to_string(to).unwrap(), world.read(&format!("here/{name}"))), ("new".into(), "mine".into()));
    }
}

#[test]
fn a_destination_that_cannot_be_searched_fails_without_hanging() {
    let world = World::new();
    let source = world.write("there/a.txt", "a");
    let here = world.path("here");
    fs::set_permissions(&here, fs::Permissions::from_mode(0o600)).unwrap();
    let (world, fates) = within_seconds(10, move || {
        let fates = [Verb::Copy, Verb::Move].map(|verb| world.bring(&[(&source, verb)]).remove(0));
        (world, fates)
    });
    fs::set_permissions(&here, fs::Permissions::from_mode(0o700)).unwrap();
    assert!(fates.iter().all(|fate| matches!(fate, Fate::Failed(_))), "{fates:?}");
    assert_eq!((world.read("there/a.txt").as_str(), world.names("here").len()), ("a", 0));
}

#[test]
fn a_bundle_keeps_its_extension_when_renamed() {
    let world = World::new();
    world.write("there/Song.logicx/data", "new");
    world.write("here/Song.logicx/data", "mine");
    assert_clean(&world.bring(&[(&world.path("there/Song.logicx"), Verb::Copy)]));
    assert_eq!(world.names("here"), ["Song 2.logicx", "Song.logicx"]);
}

#[test]
fn reports_give_no_orders_to_the_terminal() {
    let world = World::new();
    let source = world.write("there/a\u{1b}[2J\u{7}.txt", "a");
    let here = world.path("here");
    let planned = plan(&[(source, Verb::Copy)], &here, OnCollision::Rename);
    let finished = world.operator.bring(&planned, OnCollision::Rename, &AtomicBool::new(false), |_| {});
    let entries = world.operator.last_run();
    let preview = undo_preview(&entries);
    let dropped = forget_report(&entries);
    let undone = undo_report(&world.operator.undo());
    for report in [crate::plan::dry_run_report(&planned, &here), bring_report(&finished, &here), preview, dropped, undone] {
        assert!(report.contains(".txt") && !report.contains(['\u{1b}', '\u{7}']), "{report:?}");
    }
}

#[test]
fn protection_from_deletion_is_noticed() {
    let world = World::new();
    world.write("there/folder/inner/a.txt", "a");
    symlink("nowhere", world.path("there/folder/broken")).unwrap();
    let (folder, inner) = (world.path("there/folder"), world.path("there/folder/inner"));
    removable(&folder).unwrap();
    run("/bin/chmod", &["+a", "everyone deny delete"], &inner);
    let refusal = removable(&folder).unwrap_err().to_string();
    assert!(refusal.contains("inner is protected from being deleted"), "{refusal}");
}

#[test]
#[ignore = "attaches a disk image"]
fn a_protected_folder_is_not_half_moved_to_another_drive() {
    let world = World::new();
    let drive = Drive::new(&world, "APFS", 20);
    world.write("there/folder/a.txt", "a");
    world.write("there/folder/inner/b.txt", "b");
    let folder = world.path("there/folder");
    run("/bin/chmod", &["+a", "everyone deny delete"], &world.path("there/folder/inner"));
    let before = fingerprint(&folder).unwrap();
    let fates = world.bring_to(&drive.mount, &[(&folder, Verb::Move)], OnCollision::Rename);
    assert!(matches!(&fates[0], Fate::Failed(reason) if reason.contains("protected")), "{fates:?}");
    assert_eq!(fingerprint(&folder).unwrap(), before);
    assert!(!drive.mount.join("folder").exists());
    drop(drive);
}
