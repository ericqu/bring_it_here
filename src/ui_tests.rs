use super::*;
use crate::ops::Operator;
use crate::recent::home;
use crate::settings::{Recency, Store};
use gpui_kit::AppContext;
use gpui_kit::base::Root;
use gpui_kit::test::{TestEventExt, TestWindowExt};
use gpui_kit::{AnyWindowHandle, Modifiers, MouseButton, TestAppContext, point, size};
use std::cell::RefCell;

type Done = Rc<RefCell<Vec<Outcome>>>;

fn item(name: &str, added: i64) -> Item {
    Item { path: format!("/source/{name}").into(), name: name.into(), is_dir: false, size: 1, added, date: added }
}

fn open(destination: &Path, items: Vec<Item>, cx: &mut TestAppContext) -> (AnyWindowHandle, Entity<Overlay>, Done) {
    open_with(Settings::default(), destination, items, cx)
}

fn open_with(
    settings: Settings,
    destination: &Path,
    items: Vec<Item>,
    cx: &mut TestAppContext,
) -> (AnyWindowHandle, Entity<Overlay>, Done) {
    let store = cx.new(|_| Store { settings, problem: None, file: PathBuf::from("/nonexistent/settings.jsonc") });
    open_store(store, destination, items, cx)
}

fn open_store(
    store: Entity<Store>,
    destination: &Path,
    items: Vec<Item>,
    cx: &mut TestAppContext,
) -> (AnyWindowHandle, Entity<Overlay>, Done) {
    let runner = Runner { operator: operator(Path::new("/nonexistent")), for_real: false };
    open_runner(runner, store, destination, items, cx)
}

/// Keeps its history in `folder`, and never touches the real Trash.
fn operator(folder: &Path) -> Operator {
    Operator {
        history: folder.join("history.jsonl"),
        trash: |path| std::fs::rename(path, path.with_extension("trashed")),
    }
}

fn open_runner(
    runner: Runner,
    store: Entity<Store>,
    destination: &Path,
    items: Vec<Item>,
    cx: &mut TestAppContext,
) -> (AnyWindowHandle, Entity<Overlay>, Done) {
    cx.update(gpui_kit::init);
    let done = Done::default();
    let (mut overlay, sink) = (None, done.clone());
    let window = cx.open_window(size(px(860.), px(500.)), |window, cx| {
        let on_done = move |outcome, _: &mut App| sink.borrow_mut().push(outcome);
        let view = cx.new(|cx| Overlay::new(destination.into(), items, store, runner, on_done, window, cx));
        overlay = Some(view.clone());
        Root::new(view, window, cx)
    });
    (window.into(), overlay.unwrap(), done)
}

/// Presses keys through the real window, so bindings and focus take part.
/// A modifier's name alone, such as `shift`, taps it.
fn press(window: AnyWindowHandle, keys: &[&str], cx: &mut TestAppContext) {
    for key in keys {
        cx.update_window(window, |_, window, cx| {
            window.render_frame(cx);
            let modifier = match *key {
                "shift" => Modifiers::shift(),
                "cmd" => Modifiers::command(),
                "alt" => Modifiers::alt(),
                _ => return window.press(key, cx),
            };
            window.change_modifiers(modifier, cx);
            window.change_modifiers(Modifiers::default(), cx);
        })
        .unwrap();
        cx.run_until_parked();
    }
}

fn type_text(window: AnyWindowHandle, text: &str, cx: &mut TestAppContext) {
    cx.update_window(window, |_, window, cx| {
        window.render_frame(cx);
        window.input(text, cx);
    })
    .unwrap();
    cx.run_until_parked();
}

fn tray(overlay: &Entity<Overlay>, cx: &mut TestAppContext) -> Vec<(String, Verb)> {
    cx.read(|cx| overlay.read(cx).session.tray.iter().map(|entry| (entry.item.name.clone(), entry.verb)).collect())
}

fn query(overlay: &Entity<Overlay>, cx: &mut TestAppContext) -> String {
    cx.read(|cx| overlay.read(cx).query.read(cx).value().to_string())
}

fn abc() -> Vec<Item> {
    vec![item("a.txt", 3), item("b.txt", 2), item("c.txt", 1)]
}

#[gpui_kit::test]
fn list_keys_choose_items_and_switch_verbs(cx: &mut TestAppContext) {
    let (window, overlay, _) = open(Path::new("/dest"), abc(), cx);
    press(window, &["down", "space", "down", "shift", "down", "space", "shift"], cx);
    let expected = [("a.txt", Verb::Copy), ("b.txt", Verb::Move), ("c.txt", Verb::Move)];
    assert_eq!(tray(&overlay, cx), expected.map(|(name, verb)| (name.to_string(), verb)));
    // Space again takes the item back out.
    press(window, &["space"], cx);
    assert_eq!(tray(&overlay, cx).len(), 2);
    // In the tray, `⇧` switches and Space removes.
    press(window, &["right", "shift", "down", "space"], cx);
    assert_eq!(tray(&overlay, cx), [("a.txt".to_string(), Verb::Move)]);
}

#[gpui_kit::test]
fn hyphen_and_space_are_text_in_the_search(cx: &mut TestAppContext) {
    let (window, overlay, _) = open(Path::new("/dest"), vec![item("a-b c.txt", 1), item("z.txt", 2)], cx);
    type_text(window, "a-b c", cx);
    assert_eq!(query(&overlay, cx), "a-b c");
    assert!(tray(&overlay, cx).is_empty());
    assert_eq!(cx.read(|cx| overlay.read(cx).session.visible.len()), 1);
}

#[gpui_kit::test]
fn tab_completes_from_the_list(cx: &mut TestAppContext) {
    let (window, overlay, _) = open(Path::new("/dest"), vec![item("report-1.pdf", 2), item("report-2.pdf", 1)], cx);
    type_text(window, "rep", cx);
    press(window, &["tab"], cx);
    assert_eq!(query(&overlay, cx), "report-");
    // The caret must be at the end, so that typing continues the name.
    type_text(window, "2", cx);
    assert_eq!(query(&overlay, cx), "report-2");
}

#[gpui_kit::test]
fn a_letter_in_the_list_returns_to_the_search(cx: &mut TestAppContext) {
    let (window, overlay, _) = open(Path::new("/dest"), abc(), cx);
    press(window, &["down", "b"], cx);
    assert_eq!(cx.read(|cx| overlay.read(cx).session.zone), Zone::Search);
    assert_eq!(query(&overlay, cx), "b");
    type_text(window, ".txt", cx);
    assert_eq!(query(&overlay, cx), "b.txt");
}

#[gpui_kit::test]
fn shift_down_chooses_a_range(cx: &mut TestAppContext) {
    let (window, overlay, _) = open(Path::new("/dest"), abc(), cx);
    press(window, &["down", "shift-down", "shift-down"], cx);
    assert_eq!(tray(&overlay, cx).len(), 3);
}

#[gpui_kit::test]
fn enter_reports_and_changes_nothing(cx: &mut TestAppContext) {
    let root = tempfile::tempdir().unwrap();
    let here = root.path().join("here");
    std::fs::create_dir(&here).unwrap();
    std::fs::write(here.join("a.txt"), "existing").unwrap();
    let source = root.path().join("a.txt");
    std::fs::write(&source, "new").unwrap();
    let (window, _, done) = open(&here, vec![Item::read(source.clone(), Recency::DateAdded).unwrap()], cx);
    // Straight from the search field, with an empty tray.
    press(window, &["enter"], cx);
    let done = done.borrow();
    let [Outcome::DryRun(report)] = done.as_slice() else { panic!("expected one dry run") };
    assert!(report.contains("would copy") && report.contains("a 2.txt"), "{report}");
    assert_eq!(std::fs::read_to_string(source).unwrap(), "new");
    assert_eq!(std::fs::read_dir(&here).unwrap().count(), 1);
    assert_eq!(std::fs::read_to_string(here.join("a.txt")).unwrap(), "existing");
}

#[gpui_kit::test]
fn the_desktop_needs_a_second_enter(cx: &mut TestAppContext) {
    let (window, _, done) = open(&home().join("Desktop"), abc(), cx);
    press(window, &["enter", "down", "enter"], cx);
    assert!(done.borrow().is_empty(), "another key must cancel the confirmation");
    press(window, &["enter"], cx);
    assert_eq!(done.borrow().len(), 1);
}

#[gpui_kit::test]
fn new_results_do_not_move_a_used_highlight(cx: &mut TestAppContext) {
    let (window, overlay, _) = open(Path::new("/dest"), abc(), cx);
    let refresh = |added: i64, cx: &mut TestAppContext| {
        overlay.update(cx, |overlay, _| {
            let mut items = overlay.session.items.clone();
            items.push(item(&format!("new-{added}.txt"), added));
            overlay.session.set_items(items);
            overlay.session.current().unwrap().name.clone()
        })
    };
    assert_eq!(refresh(10, cx), "new-10.txt", "untouched: follow the newest");
    press(window, &["down", "down"], cx);
    assert_eq!(refresh(20, cx), "a.txt", "touched: stay on the same item");
}

#[gpui_kit::test]
fn shift_only_switches_when_tapped_alone(cx: &mut TestAppContext) {
    let (window, overlay, _) = open(Path::new("/dest"), abc(), cx);
    // While typing, and for other modifiers, a tap does nothing.
    press(window, &["shift", "down", "cmd", "alt"], cx);
    assert!(tray(&overlay, cx).is_empty());
    assert_eq!(cx.read(|cx| overlay.read(cx).session.zone), Zone::List);
    // Held for `⇧↓`, it chooses items without switching them.
    cx.update_window(window, |_, window, cx| {
        window.change_modifiers(Modifiers::shift(), cx);
        window.key_down("down", false, cx);
        window.key_up("down", cx);
        window.change_modifiers(Modifiers::default(), cx);
    })
    .unwrap();
    let copies = ["a.txt", "b.txt"].map(|name| (name.to_string(), Verb::Copy));
    assert_eq!(tray(&overlay, cx), copies);
    // Held for a click, neither.
    cx.update_window(window, |_, window, cx| {
        let header = point(px(200.), px(20.));
        window.change_modifiers(Modifiers::shift(), cx);
        window.pointer_down(header, MouseButton::Left, cx);
        window.pointer_up(header, MouseButton::Left, cx);
        window.change_modifiers(Modifiers::default(), cx);
    })
    .unwrap();
    assert_eq!(tray(&overlay, cx), copies);
}

#[gpui_kit::test]
fn a_hyphen_in_the_list_is_typed_in_the_search(cx: &mut TestAppContext) {
    let (window, overlay, _) = open(Path::new("/dest"), abc(), cx);
    press(window, &["down", "-"], cx);
    assert_eq!(query(&overlay, cx), "-");
    assert!(tray(&overlay, cx).is_empty());
}

#[gpui_kit::test]
fn the_settings_open_over_the_list_and_keep_the_tray(cx: &mut TestAppContext) {
    let (window, overlay, done) = open(Path::new("/dest"), abc(), cx);
    let is_open = |cx: &mut TestAppContext| cx.read(|cx| overlay.read(cx).panel.is_some());
    press(window, &["down", "space", "cmd-,"], cx);
    assert!(is_open(cx));
    // Keys go to the settings, not to the list behind them.
    type_text(window, "font", cx);
    press(window, &["down", "space", "enter"], cx);
    assert_eq!(query(&overlay, cx), "");
    assert_eq!(tray(&overlay, cx).len(), 1);
    // Esc first clears the settings search, then closes.
    press(window, &["escape"], cx);
    assert!(is_open(cx));
    press(window, &["escape"], cx);
    assert!(!is_open(cx));
    press(window, &["cmd-,", "cmd-,"], cx);
    assert!(!is_open(cx));
    assert!(done.borrow().is_empty());
    // The search field has the focus again.
    type_text(window, "b", cx);
    assert_eq!(query(&overlay, cx), "b");
}

#[gpui_kit::test]
fn changes_apply_at_once_and_are_saved(cx: &mut TestAppContext) {
    let folder = tempfile::tempdir().unwrap();
    let file = folder.path().join("settings.jsonc");
    let store = cx.new(|_| Store::open(file.clone()));
    let (window, overlay, _) = open_store(store.clone(), Path::new("/dest"), abc(), cx);
    store.update(cx, |store, cx| store.edit(|settings| settings.default_verb = Verb::Move, cx));
    press(window, &["down", "space"], cx);
    assert_eq!(tray(&overlay, cx), [("a.txt".to_string(), Verb::Move)]);
    // Bind "choose" to a tapped modifier by pressing it, as on the Keyboard page.
    press(window, &["cmd-,"], cx);
    let panel = cx.read(|cx| overlay.read(cx).panel.as_ref().unwrap().0.clone());
    panel.update(cx, |panel, _| panel.start_recording_choose());
    press(window, &["alt", "cmd-,", "down", "down", "alt"], cx);
    assert_eq!(tray(&overlay, cx).len(), 2);
    let saved = Settings::parse(&std::fs::read_to_string(&file).unwrap()).unwrap();
    assert_eq!((saved.default_verb, saved.keybindings.choose.as_str()), (Verb::Move, "option"));
    // A key that is already used is refused, and said so.
    press(window, &["cmd-,"], cx);
    let panel = cx.read(|cx| overlay.read(cx).panel.as_ref().unwrap().0.clone());
    panel.update(cx, |panel, _| panel.start_recording_choose());
    press(window, &["enter"], cx);
    cx.read(|cx| {
        let store = store.read(cx);
        assert_eq!(store.settings.keybindings.choose, "option");
        assert!(store.problem.is_some());
    });
}

#[gpui_kit::test]
fn settings_change_the_verb_and_the_keys(cx: &mut TestAppContext) {
    let settings = Settings::parse(
        r#"{ "defaultVerb": "move", "keybindings": { "choose": "x", "toggleVerb": "option" } }"#,
    );
    let (window, overlay, _) = open_with(settings.unwrap(), Path::new("/dest"), abc(), cx);
    // Shift is no longer bound, so it neither switches nor leaves the list.
    press(window, &["down", "x", "shift", "down", "x", "alt"], cx);
    let expected = [("a.txt", Verb::Move), ("b.txt", Verb::Copy)];
    assert_eq!(tray(&overlay, cx), expected.map(|(name, verb)| (name.to_string(), verb)));
}

#[gpui_kit::test]
fn the_divider_can_be_dragged_and_fits_on_double_click(cx: &mut TestAppContext) {
    let long = "a-file-with-quite-a-long-name-to-show-in-full.txt";
    let (window, overlay, _) = open(Path::new("/dest"), vec![item(long, 2), item("b.txt", 1)], cx);
    let width = |cx: &mut TestAppContext| {
        cx.update_window(window, |_, window, cx| overlay.read(cx).tray_width(window)).unwrap()
    };
    let drag = |by: f32, cx: &mut TestAppContext| {
        cx.update_window(window, |_, window, cx| {
            window.render_frame(cx);
            let start = window.find("divider").bounds().center();
            window.pointer_down(start, MouseButton::Left, cx);
            for part in [0.5, 1.] {
                window.pointer_move(start + point(px(by * part), px(0.)), Some(MouseButton::Left), cx);
            }
            window.pointer_up(start + point(px(by), px(0.)), MouseButton::Left, cx);
        })
        .unwrap();
    };
    let before = width(cx);
    drag(-100., cx);
    assert!((width(cx) - before - px(100.)).abs() < px(2.), "{before} then {}", width(cx));
    // Neither column can disappear.
    drag(2000., cx);
    assert_eq!(width(cx), MIN_COLUMN);
    drag(-2000., cx);
    assert!(width(cx) < px(860. - 170.));
    // Dragging must not have chosen anything.
    assert!(tray(&overlay, cx).is_empty());

    let fit = |cx: &mut TestAppContext| {
        cx.update_window(window, |_, window, cx| window.double_click("divider", cx)).unwrap();
        width(cx)
    };
    assert!((fit(cx) - before).abs() < px(1.), "an empty tray goes back to the default");
    press(window, &["down", "down", "space"], cx);
    let short = fit(cx);
    press(window, &["up", "space"], cx);
    assert!(fit(cx) > short);
}

/// An overlay that really brings `names` from `root/there` to `root/here`.
fn open_for_real(
    root: &Path,
    names: &[&str],
    cx: &mut TestAppContext,
) -> (AnyWindowHandle, Entity<Overlay>, Done) {
    let (there, here) = (root.join("there"), root.join("here"));
    std::fs::create_dir_all(&here).unwrap();
    std::fs::create_dir_all(&there).unwrap();
    let items = names.iter().map(|name| {
        std::fs::write(there.join(name), name).unwrap();
        Item::read(there.join(name), Recency::DateAdded).unwrap()
    });
    let items = items.collect();
    let store = cx.new(|_| Store { settings: Settings::default(), problem: None, file: root.join("settings.jsonc") });
    open_runner(Runner { operator: operator(root), for_real: true }, store, &here, items, cx)
}

#[gpui_kit::test]
fn enter_brings_for_real_and_undo_takes_two_presses(cx: &mut TestAppContext) {
    let root = tempfile::tempdir().unwrap();
    let root = root.path().canonicalize().unwrap();
    let (window, overlay, done) = open_for_real(&root, &["a.txt", "b.txt"], cx);
    press(window, &["down", "space", "down", "shift", "enter"], cx);
    assert!(matches!(done.borrow().as_slice(), [Outcome::Done(_)]));
    let is_there = |path: &str| root.join(path).exists();
    let moved = tray(&overlay, cx).into_iter().find(|(_, verb)| *verb == Verb::Move).unwrap().0;
    assert!(is_there("here/a.txt") && is_there("here/b.txt"));
    assert!(!is_there(&format!("there/{moved}")));

    press(window, &["cmd-z"], cx);
    assert!(is_there(&format!("here/{moved}")), "the first press only asks");
    press(window, &["up", "cmd-z"], cx);
    assert!(is_there(&format!("here/{moved}")), "another key cancels");
    press(window, &["cmd-z"], cx);
    assert!(is_there("there/a.txt") && is_there("there/b.txt"));
    assert!(!is_there("here/a.txt") && !is_there("here/b.txt"));
    press(window, &["cmd-z"], cx);
    let message = cx.read(|cx| overlay.read(cx).session.message.clone());
    assert_eq!(message.as_deref(), Some("There is nothing to undo."));
}

#[gpui_kit::test]
fn failures_stay_on_screen_with_their_items(cx: &mut TestAppContext) {
    let root = tempfile::tempdir().unwrap();
    let root = root.path().canonicalize().unwrap();
    let (window, overlay, done) = open_for_real(&root, &["a.txt", "b.txt"], cx);
    press(window, &["down", "space", "down", "space"], cx);
    // The history cannot be written, so nothing may start.
    std::fs::create_dir(root.join("history.jsonl")).unwrap();
    press(window, &["enter"], cx);
    assert!(done.borrow().is_empty());
    assert_eq!(tray(&overlay, cx).len(), 2);
    assert!(cx.read(|cx| overlay.read(cx).session.message.clone()).unwrap().contains("FAILED"));
    assert_eq!(std::fs::read_dir(root.join("here")).unwrap().count(), 0);
    // Once the obstacle is gone, Enter tries again.
    std::fs::remove_dir(root.join("history.jsonl")).unwrap();
    press(window, &["enter"], cx);
    assert_eq!(done.borrow().len(), 1);
    assert_eq!(std::fs::read_dir(root.join("here")).unwrap().count(), 2);
}

#[gpui_kit::test]
fn a_dry_run_never_undoes(cx: &mut TestAppContext) {
    let root = tempfile::tempdir().unwrap();
    let root = root.path().canonicalize().unwrap();
    let (window, overlay, _) = open_for_real(&root, &["a.txt"], cx);
    // Nothing was pointed at yet, so the first Enter only asks.
    press(window, &["enter"], cx);
    assert!(!root.join("here/a.txt").exists());
    press(window, &["enter"], cx);
    assert!(root.join("here/a.txt").exists());
    overlay.update(cx, |overlay, _| overlay.session.runner.for_real = false);
    press(window, &["cmd-z", "cmd-z", "cmd-z"], cx);
    assert!(root.join("here/a.txt").exists());
    assert!(cx.read(|cx| overlay.read(cx).session.message.clone()).unwrap().contains("Dry run"));
}
