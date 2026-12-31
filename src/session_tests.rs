use super::*;
use crate::recent::Found;
use std::fs;
use tempfile::TempDir;

/// A session that really brings files from `there` to `here`.
struct World {
    root: TempDir,
    session: Session,
}

impl World {
    fn new(names: &[&str]) -> Self {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().canonicalize().unwrap();
        for folder in ["there", "here"] {
            fs::create_dir(path.join(folder)).unwrap();
        }
        let operator = Operator {
            history: path.join("history.jsonl"),
            trash: |path| fs::rename(path, path.with_extension("trashed")),
        };
        let items = names.iter().zip((1..100).rev()).map(|(name, date)| item(&path, name, date)).collect();
        let runner = Runner { operator, for_real: true };
        Self { session: Session::new(path.join("here"), items, Settings::default(), runner), root }
    }

    fn path(&self, path: &str) -> PathBuf {
        self.root.path().canonicalize().unwrap().join(path)
    }

    fn read(&self, path: &str) -> String {
        fs::read_to_string(self.path(path)).unwrap()
    }

    /// Presses a key and does the work it starts. Returns whether it is all over.
    fn press(&mut self, key: &str) -> bool {
        let action = if key == "undo" { self.session.undo() } else { self.session.press(key, false, None) };
        match action {
            Action::Bring(job) => self.session.brought(&job.run()).is_some(),
            Action::CheckUndo(operator) => {
                self.session.show_undo(&check_undo(&operator), "^Z");
                false
            }
            Action::Undo(job) => {
                self.session.undone(job.run());
                false
            }
            Action::Finish(_) => true,
            _ => false,
        }
    }

    fn message(&self) -> &str {
        self.session.message.as_deref().unwrap_or_default()
    }
}

fn item(root: &Path, name: &str, date: i64) -> Item {
    let path = root.join("there").join(name);
    fs::write(&path, name).unwrap();
    Item { path, name: name.into(), is_dir: false, size: 1, added: date, date }
}

#[test]
fn a_taken_name_is_told_before_the_highlighted_item_is_brought() {
    let mut world = World::new(&["a.txt"]);
    fs::write(world.path("here/a.txt"), "mine").unwrap();
    assert!(!world.press("enter"));
    let question = world.session.confirmation().unwrap();
    assert_eq!(question, "Press Enter again to bring a.txt as a 2.txt (that name is taken).");
    assert!(!world.path("here/a 2.txt").exists());
    // The new name was taken meanwhile, so the question is another one.
    fs::write(world.path("here/a 2.txt"), "mine too").unwrap();
    assert!(!world.press("enter"));
    assert!(world.session.confirmation().unwrap().contains("a 3.txt"));
    assert!(world.press("enter"));
    assert_eq!((world.read("here/a.txt"), world.read("here/a 3.txt")), ("mine".into(), "a.txt".into()));
}

#[test]
fn one_enter_brings_only_an_item_that_was_pointed_at() {
    // Right after opening, the highlight is just where it happens to be.
    let mut world = World::new(&["a.txt"]);
    assert!(!world.press("enter") && !world.path("here/a.txt").exists());
    assert_eq!(world.session.confirmation().unwrap(), "Press Enter again to bring a.txt.");
    assert!(world.press("enter"));
    assert_eq!(world.read("here/a.txt"), "a.txt");
    // Moving or searching is enough.
    let mut world = World::new(&["a.txt"]);
    world.press("down");
    assert!(world.press("enter"));
    let mut world = World::new(&["a.txt"]);
    world.session.search("a");
    assert!(world.press("enter"));
}

#[test]
fn nothing_brought_is_not_the_end() {
    let mut world = World::new(&["a.txt", "b.txt"]);
    fs::remove_file(world.path("there/a.txt")).unwrap();
    assert!(!world.press("enter"));
    assert!(world.message().contains("Nothing was brought") && world.message().contains("no longer exists"));
    // The same for chosen items, which stay in the tray.
    world.press("down");
    world.press("space");
    assert!(!world.press("enter"));
    assert!(world.message().contains("Nothing was brought") && world.session.tray.len() == 1);
    // Gone only after the plan was made.
    world.press("space");
    world.press("down");
    world.press("space");
    let Action::Bring(job) = world.session.press("enter", false, None) else { panic!("b.txt is there") };
    fs::remove_file(world.path("there/b.txt")).unwrap();
    assert!(world.session.brought(&job.run()).is_none());
}

#[test]
fn enter_never_takes_an_item_that_has_just_appeared() {
    let mut world = World::new(&["a.txt"]);
    // The item asked about stays, whatever comes in meanwhile.
    world.press("enter");
    let newer = item(&world.path(""), "newer.txt", 1000);
    world.session.take_load(Load::Part(vec![newer]));
    assert!(world.press("enter") && world.path("here/a.txt").exists());
    // The item that was pointed at is gone, so the highlight is on another one.
    let mut world = World::new(&["a.txt", "b.txt"]);
    world.press("down");
    let other = item(&world.path(""), "b.txt", 1);
    world.session.take_load(Load::All(Found { items: vec![other], ..Found::default() }));
    assert!(!world.press("enter"));
    assert_eq!(world.session.confirmation().unwrap(), "Press Enter again to bring b.txt.");
}

#[test]
fn an_operation_that_cannot_be_undone_can_be_dropped() {
    let mut world = World::new(&["a.txt", "b.txt"]);
    world.press("down");
    assert!(world.press("enter"));
    world.press("down");
    assert!(world.press("enter"));
    fs::write(world.path("here/b.txt"), "edited by hand").unwrap();
    world.press("undo");
    assert!(world.message().contains("Press ^Z again to drop it"), "{}", world.message());
    // Another key cancels.
    world.press("up");
    world.press("undo");
    world.press("undo");
    assert!(world.message().contains("Dropped from the undo history"), "{}", world.message());
    assert_eq!(world.read("here/b.txt"), "edited by hand");
    world.press("undo");
    world.press("undo");
    assert!(world.message().contains("Undone") && !world.path("here/a.txt").exists());
}

#[test]
fn nothing_can_be_chosen_while_items_are_brought() {
    let mut world = World::new(&["a.txt", "b.txt"]);
    world.press("down");
    world.press("space");
    let Action::Bring(job) = world.session.press("enter", false, None) else { panic!("nothing started") };
    // What a click does.
    world.session.toggle_item(1);
    world.session.switch_verb(0);
    world.session.remove(0);
    assert_eq!((world.session.tray.len(), world.session.tray[0].verb), (1, Verb::Copy));
    assert!(world.session.brought(&job.run()).is_some());
}

#[test]
fn a_failed_search_keeps_the_list_and_says_so() {
    let mut world = World::new(&["a.txt"]);
    let found = Found { home_problem: Some("No index.".into()), ..Found::default() };
    assert!(world.session.take_load(Load::All(found)));
    assert_eq!((world.session.items.len(), world.session.message_lines()), (1, vec!["No index.".into()]));
    // A drive that was not searched only matters to someone who misses a file.
    let found = Found { drive_problems: vec!["USB has no Spotlight index.".into()], ..Found::default() };
    world.session.take_load(Load::All(found));
    assert!(world.session.message_lines().is_empty());
    assert!(world.session.empty_text().unwrap().ends_with("USB has no Spotlight index."));
}

#[test]
fn a_missing_permission_is_explained() {
    let mut world = World::new(&["a.txt"]);
    world.session.loading = true;
    assert!(!world.session.take_load(Load::Asking));
    assert!(world.session.message_lines()[0].starts_with("If macOS asks"));
    let refused = || Found { refused_places: vec!["iCloud Drive".into()], ..Found::default() };
    world.session.take_load(Load::All(refused()));
    assert!(world.session.message_lines().is_empty());
    let text = "iCloud Drive is not listed: macOS does not allow the app that started bring to read it.";
    assert_eq!(world.session.refused_text().unwrap(), text);
    world.session.take_load(Load::All(Found { permission_holder: Some("Terminal".into()), ..refused() }));
    assert!(world.session.refused_text().unwrap().contains("allow Terminal to read it"));
    let several = vec!["Downloads".into(), "iCloud Drive".into()];
    world.session.take_load(Load::All(Found { refused_places: several, ..refused() }));
    let text = "Downloads, iCloud Drive are not listed: macOS does not allow the app that started bring to read them.";
    assert_eq!(world.session.refused_text().unwrap(), text);
    world.session.take_load(Load::All(Found::default()));
    assert_eq!(world.session.refused_text(), None);
}

#[test]
fn a_match_that_is_already_here_is_mentioned() {
    let mut world = World::new(&["a.txt"]);
    let there = world.session.items.clone();
    let here = |name: &str| Item { path: world.path("here").join(name), name: name.into(), ..there[0].clone() };
    let items = [here("green 1.jpg"), here("green 2.jpg")].into_iter().chain(there.clone()).collect();
    world.session.take_load(Load::Part(items));
    world.session.take_load(Load::Part(Vec::new()));
    assert_eq!(world.session.items.len(), 1);
    world.session.loading = false;
    world.session.search("green");
    assert!(world.session.empty_text().unwrap().contains("\n2 recent items that match are already in this folder.\n"));
    world.session.search("green 1");
    assert!(world.session.empty_text().unwrap().contains("\ngreen 1.jpg is already in this folder.\n"));
    world.session.search("zzz");
    assert!(!world.session.empty_text().unwrap().contains("already"));
}

#[test]
fn an_empty_list_says_which_files_it_covers() {
    let mut world = World::new(&["a.txt"]);
    world.session.loading = false;
    assert_eq!(world.session.empty_text(), None);
    world.session.search("zzz");
    for (recency, days, start) in [
        (Recency::DateAdded, 30, "Nothing matches.\nOnly files added in the last 30 days are listed."),
        (Recency::DateModified, 7, "Nothing matches.\nOnly files modified in the last 7 days are listed."),
        (Recency::DateCreated, 1, "Nothing matches.\nOnly files created in the last day are listed."),
    ] {
        (world.session.settings.recency, world.session.settings.days) = (recency, days);
        assert!(world.session.empty_text().unwrap().starts_with(start));
    }
    world.session.settings.all_files = true;
    assert_eq!(world.session.empty_text().unwrap(), "Nothing matches.");
}
