//! Draws the overlay with sample files to an image:
//! `cargo run --example snapshot out.png [width height [key or x,y to click]...]`.
//! The step `fit` double-clicks the divider.
//! `BRING_SETTINGS` holds the text of a settings file to use. `BRING_DRY_RUN` draws a dry run.

use bring_it_here::recent::Item;
use bring_it_here::search::Clock;
use bring_it_here::settings::Store;
use bring_it_here::ops::Operator;
use bring_it_here::session::Runner;
use bring_it_here::ui::{DEFAULT_SIZE, Overlay};
use gpui_kit::base::Root;
use gpui_kit::test::{TestEventExt, TestWindowExt};
use gpui_kit::{AppContext, MouseButton, point, px, size};

fn main() {
    let root = tempfile::tempdir().unwrap();
    // Paths then read `~/Downloads`, not the name of a temporary folder.
    // SAFETY: nothing else is running yet.
    unsafe { std::env::set_var("HOME", root.path()) };
    let output = std::env::args().nth(1).expect("usage: snapshot out.png");
    let number = |n: usize, default| std::env::args().nth(n).map_or(default, |text| text.parse().unwrap());
    let (width, height) = (number(2, DEFAULT_SIZE.0), number(3, DEFAULT_SIZE.1));
    let mut cx = gpui_kit::HeadlessAppContext::with_platform(
        gpui_kit::platform::current_platform(true).text_system(),
        std::sync::Arc::new(gpui_kit::assets::Assets),
        gpui_kit::platform::current_headless_renderer,
    );
    cx.update(gpui_kit::init);
    let here = root.path().join("Documents/Kitchen for Anna");
    std::fs::create_dir_all(&here).unwrap();
    std::fs::write(here.join("Kitchen quote.pdf"), "x").unwrap();
    let now = Clock::read().now;
    let numbers = "Library/Mobile Documents/com~apple~Numbers/Documents";
    let files = [
        ("Downloads", "Kitchen quote.pdf", 412_000), ("Desktop", "Kitchen sink.png", 328_000),
        (numbers, "Kitchen budget.numbers", 189_000), ("Downloads", "Newsletter.pdf", 740_000),
        ("Documents/Scans", "Floor plan kitchen.pdf", 1_100_000), ("Pictures", "Garden.jpg", 3_400_000),
        ("Downloads", "Boarding pass.pdf", 96_000), ("Movies", "Birthday.mov", 214_100_000), ("Desktop", "Notes.txt", 2_000),
        ("Documents", "Taxes", 0), ("Downloads", "archive.zip", 29_900_000),
    ];
    let items: Vec<_> = files
        .iter()
        .enumerate()
        .map(|(ix, (folder, name, size))| {
            let path = root.path().join(folder).join(name);
            let is_dir = *name == "Taxes";
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            if is_dir { std::fs::create_dir(&path).unwrap() } else { std::fs::write(&path, "x").unwrap() }
            let ix = ix as i64;
            let date = now - 50 * (ix + 1).pow(4);
            Item { name: name.to_string(), is_dir, size: *size, added: date, date, path }
        })
        .collect();
    // Works on the sample files only, with a history of its own and no real Trash.
    let operator = Operator {
        history: root.path().join("history.jsonl"),
        trash: |path| std::fs::rename(path, path.with_extension("trashed")),
    };
    let runner = Runner { operator, for_real: std::env::var_os("BRING_DRY_RUN").is_none() };
    let settings_file = root.path().join("settings.jsonc");
    if let Ok(settings) = std::env::var("BRING_SETTINGS") {
        std::fs::write(&settings_file, settings).unwrap();
    }
    let window = cx
        .open_window(size(px(width), px(height)), |window, cx| {
            let store = cx.new(|_| Store::open(settings_file));
            let view = cx.new(|cx| Overlay::new(here.clone(), items, store, runner, |_, _| {}, window, cx));
            cx.new(|cx| Root::new(view, window, cx))
        })
        .unwrap();
    let mut steps: Vec<_> = std::env::args().skip(4).collect();
    if steps.is_empty() {
        // One project, whose files are in several folders and have its name in theirs.
        steps = "kitchen".chars().map(String::from).collect();
        steps.extend(["down", "space", "down", "space", "shift", "down", "space", "down", "space"].map(String::from));
    }
    for step in steps {
        cx.update_window(window.into(), |_, window, cx| {
            window.render_frame(cx);
            match step.split_once(',').and_then(|(x, y)| Some((x.parse().ok()?, y.parse().ok()?))) {
                Some((x, y)) => {
                    let at = point(px(x), px(y));
                    window.pointer_down(at, MouseButton::Left, cx);
                    window.pointer_up(at, MouseButton::Left, cx);
                }
                None if step == "fit" => window.double_click("divider", cx),
                None => window.press(&step, cx),
            }
            window.render_frame(cx);
        })
        .unwrap();
        cx.run_until_parked();
    }
    cx.capture_screenshot(window.into()).unwrap().save(output).unwrap();
}
