use super::*;
use crate::ops::Operator;
use crate::recent::home;
use crate::settings::{Recency, Settings};
use ratatui::Terminal;
use ratatui::backend::TestBackend;

fn item(name: &str, added: i64) -> Item {
    Item { path: format!("/source/{name}").into(), name: name.into(), is_dir: false, size: 1, added, date: added }
}

fn abc() -> Vec<Item> {
    vec![item("a.txt", 3), item("b.txt", 2), item("c.txt", 1)]
}

fn open_with(settings: Settings, destination: &Path, items: Vec<Item>, root: &Path, for_real: bool) -> Tui {
    let operator = Operator {
        history: root.join("history.jsonl"),
        trash: |path| std::fs::rename(path, path.with_extension("trashed")),
    };
    let store = Store { settings, problem: None, file: "/nonexistent/settings.jsonc".into() };
    Tui::new(destination.into(), items, &store, Runner { operator, for_real })
}

fn open(items: Vec<Item>) -> Tui {
    open_with(Settings::default(), Path::new("/dest"), items, Path::new("/nonexistent"), false)
}

/// Presses keys such as `down`, `^t`, `⇧down` or `x`, waiting for any work they start.
fn press(tui: &mut Tui, keys: &[&str]) -> Option<Outcome> {
    for key in keys {
        let (modifiers, name) = match (key.strip_prefix('^'), key.strip_prefix('⇧')) {
            (Some(name), _) => (KeyModifiers::CONTROL, name),
            (_, Some(name)) => (KeyModifiers::SHIFT, name),
            _ => (KeyModifiers::NONE, *key),
        };
        let code = match name {
            "enter" => KeyCode::Enter,
            "esc" => KeyCode::Esc,
            "tab" => KeyCode::Tab,
            "up" => KeyCode::Up,
            "down" => KeyCode::Down,
            "left" => KeyCode::Left,
            "right" => KeyCode::Right,
            "backspace" => KeyCode::Backspace,
            "space" => KeyCode::Char(' '),
            char => KeyCode::Char(char.chars().next().unwrap()),
        };
        let mut outcome = tui.key(KeyEvent::new(code, modifiers));
        while outcome.is_none() && (tui.session.is_running() || (*key == "^z" && tui.session.message.is_none())) {
            outcome = tui.wait().unwrap();
        }
        if outcome.is_some() {
            return outcome;
        }
    }
    None
}

fn type_text(tui: &mut Tui, text: &str) {
    for char in text.chars() {
        assert!(tui.key(KeyEvent::from(KeyCode::Char(char))).is_none());
    }
}

fn tray(tui: &Tui) -> Vec<(&str, Verb)> {
    tui.session.tray.iter().map(|entry| (entry.item.name.as_str(), entry.verb)).collect()
}

fn screen(tui: &mut Tui, width: u16, height: u16) -> String {
    let mut terminal = Terminal::new(TestBackend::new(width, height)).unwrap();
    terminal.draw(|frame| tui.draw(frame)).unwrap();
    // The test screen cannot be printed without any columns.
    if width == 0 { String::new() } else { terminal.backend().to_string() }
}

#[test]
fn the_same_keys_work_as_in_the_window() {
    let mut tui = open(abc());
    press(&mut tui, &["down", "space", "down", "^t", "down", "space", "^t"]);
    assert_eq!(tray(&tui), [("a.txt", Verb::Copy), ("b.txt", Verb::Move), ("c.txt", Verb::Move)]);
    press(&mut tui, &["right", "^t", "down", "space"]);
    assert_eq!(tray(&tui), [("a.txt", Verb::Move), ("c.txt", Verb::Move)]);
    press(&mut tui, &["left", "b"]);
    assert_eq!((tui.session.zone, tui.query.value()), (Zone::Search, "b"));
    let mut tui = open(abc());
    press(&mut tui, &["down", "⇧down", "⇧down"]);
    assert_eq!(tray(&tui).len(), 3);
}

#[test]
fn the_search_field_edits_text() {
    let mut tui = open(vec![item("a-b c.txt", 1), item("report-1.pdf", 3), item("report-2.pdf", 2)]);
    type_text(&mut tui, "a-b c");
    assert_eq!((tui.query.value(), tui.session.visible.len()), ("a-b c", 1));
    press(&mut tui, &["^t", "^u"]);
    assert_eq!((tui.query.value(), tui.session.visible.len()), ("", 3));
    type_text(&mut tui, "rep");
    press(&mut tui, &["tab"]);
    type_text(&mut tui, "2");
    assert_eq!(tui.query.value(), "report-2");
    press(&mut tui, &["left", "backspace"]);
    assert_eq!(tui.query.value(), "report2");
}

#[test]
fn pasted_lines_are_text_and_never_bring_anything() {
    let mut tui = open(abc());
    let pasted = Message::Event(Ok(Event::Paste("a\nb\r\n".into())));
    assert!(tui.take(pasted).unwrap().is_none());
    assert_eq!(tui.query.value(), "a b");
}

#[test]
fn bound_modifiers_have_stand_ins() {
    let text = r#"{ "keybindings": { "choose": "option", "toggleVerb": "x" } }"#;
    let mut tui = open_with(Settings::parse(text).unwrap(), Path::new("/dest"), abc(), Path::new("/none"), false);
    press(&mut tui, &["down", "space", "down", "x"]);
    assert_eq!(tray(&tui), [("a.txt", Verb::Copy), ("b.txt", Verb::Move)]);
    assert!(tui.hints().starts_with("Space choose   X Copy/Move"), "{}", tui.hints());
}

#[test]
fn everything_is_drawn() {
    let mut items = abc();
    items[1].is_dir = true;
    let mut tui = open(items);
    let shown = screen(&mut tui, 100, 20);
    for text in ["Bring to /dest", "DRY RUN", "Search, or filter", "a.txt", "b.txt/", "/source", "Nothing chosen", "Tab complete"] {
        assert!(shown.contains(text), "{text} is missing from:\n{shown}");
    }
    press(&mut tui, &["down", "^t"]);
    let shown = screen(&mut tui, 100, 20);
    assert!(shown.contains("Bringing here (1)") && shown.contains("Move a.txt"), "{shown}");
}

#[test]
fn any_size_and_any_name_can_be_drawn() {
    let names = ["\u{1b}]0;owned\u{7}.txt", "日本語のとても長い名前のファイル.txt", "e\u{301}.txt", "👩‍👩‍👧.png"];
    let mut tui = open(names.iter().enumerate().map(|(ix, name)| item(name, ix as i64)).collect());
    press(&mut tui, &["down", "⇧down", "⇧down", "⇧down", "right"]);
    tui.session.message = Some("a\nb\nc".into());
    for (width, height) in [(0, 0), (1, 1), (5, 3), (20, 6), (41, 9), (80, 24), (300, 90)] {
        let shown = screen(&mut tui, width, height);
        assert!(!shown.contains(['\u{1b}', '\u{7}']));
    }
    assert_eq!(fit("日本語", 4), "日…");
    assert_eq!((fit_path("~/a/client", 7), fit_path("~/a", 7)), ("…client".into(), "~/a".into()));
    assert_eq!((fit("abc", 3), fit("abcd", 3), fit("abc", 0)), ("abc".into(), "ab…".into(), String::new()));
}

#[test]
fn the_highlight_stays_in_view() {
    let mut tui = open((0..100).map(|ix| item(&format!("file-{ix:02}.txt"), 100 - ix)).collect());
    for (key, times, name) in [("down", 60, "file-59.txt"), ("up", 40, "file-19.txt"), ("down", 100, "file-99.txt")] {
        for _ in 0..times {
            press(&mut tui, &[key]);
            screen(&mut tui, 90, 20);
        }
        assert!(screen(&mut tui, 90, 20).contains(&format!("› {:4} {name}", "")), "{}", screen(&mut tui, 90, 20));
    }
}

#[test]
fn the_desktop_needs_a_second_enter() {
    let mut tui = open_with(Settings::default(), &home().join("Desktop"), abc(), Path::new("/none"), false);
    assert!(press(&mut tui, &["enter", "down", "enter"]).is_none(), "another key must cancel the confirmation");
    assert!(screen(&mut tui, 90, 20).contains("Press Enter again"));
    assert!(matches!(press(&mut tui, &["enter"]), Some(Outcome::DryRun(_))));
}

#[test]
fn enter_brings_for_real_and_undo_takes_two_presses() {
    let root = tempfile::tempdir().unwrap();
    let root = root.path().canonicalize().unwrap();
    let (there, here) = (root.join("there"), root.join("here"));
    std::fs::create_dir(&there).unwrap();
    std::fs::create_dir(&here).unwrap();
    std::fs::write(there.join("a.txt"), "a").unwrap();
    let items = vec![Item::read(there.join("a.txt"), Recency::DateAdded).unwrap()];
    let mut tui = open_with(Settings::default(), &here, items, &root, true);
    // Without a history nothing may start, and the reason stays on screen.
    std::fs::create_dir(root.join("history.jsonl")).unwrap();
    assert!(press(&mut tui, &["down", "^t", "enter"]).is_none());
    assert!(screen(&mut tui, 100, 20).contains("FAILED"));
    std::fs::remove_dir(root.join("history.jsonl")).unwrap();
    assert!(matches!(press(&mut tui, &["enter"]), Some(Outcome::Done(_))));
    assert!(here.join("a.txt").exists() && !there.join("a.txt").exists());

    press(&mut tui, &["^z"]);
    assert!(here.join("a.txt").exists(), "the first press only asks");
    assert!(screen(&mut tui, 100, 20).contains("Press ^Z again"));
    press(&mut tui, &["^z"]);
    assert!(there.join("a.txt").exists() && !here.join("a.txt").exists());
}
