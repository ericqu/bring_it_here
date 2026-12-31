use bring_it_here::{about, front};
use bring_it_here::ops::{Operator, forget_report, undo_preview, undo_report};
use bring_it_here::recent;
use bring_it_here::settings::{self, Store};
use bring_it_here::session::{Outcome, Runner};
use bring_it_here::{tui, ui};
use clap::Parser;
use gpui_kit::{App, AppContext, AsyncApp, PathPromptOptions, TaskExt};
use std::cell::Cell;
use std::io::{IsTerminal, Write, stdin, stdout};
use std::path::PathBuf;
use std::rc::Rc;

/// Collect recent files from across your Mac into one folder.
#[derive(Parser)]
#[command(name = "bring", version, after_help = concat!("Help: ", env!("CARGO_PKG_HOMEPAGE")))]
struct Args {
    /// Where to bring the items. Defaults to the current directory.
    destination: Option<PathBuf>,
    /// Bring to the folder of the app in front: Finder, Terminal or a web browser. For hotkeys.
    #[arg(long, conflicts_with = "destination")]
    front_app: bool,
    /// Stay in the terminal instead of opening the window.
    #[arg(long, conflicts_with = "front_app")]
    tui: bool,
    /// Show what would happen without changing any file.
    #[arg(long)]
    dry_run: bool,
    /// Undo what was brought last, without opening the window.
    #[arg(long, conflicts_with_all = ["destination", "front_app", "tui"])]
    undo: bool,
    /// Drop the last operation from the undo history, without undoing it. The files stay.
    #[arg(long, conflicts_with_all = ["destination", "front_app", "tui", "dry_run", "undo"])]
    forget: bool,
    /// Print the licenses of bring and of the software it is built with.
    #[arg(long, exclusive = true)]
    licenses: bool,
}

fn main() {
    let args = Args::parse();
    if args.licenses {
        // Fails when the reader has seen enough, as in `bring --licenses | head`.
        let _ = stdout().write_all(about::licenses().as_bytes());
        return;
    }
    let runner = Runner { operator: Operator::default(), for_real: !args.dry_run };
    if args.undo {
        return undo(&runner);
    }
    if args.forget {
        return forget(&runner);
    }
    let store = Store::open(settings::default_file());
    if args.front_app {
        // Before the app starts, since it then becomes the one in front.
        let app = front::front_app();
        let settings = store.settings.clone();
        // In parallel with the launch, so that asking Finder adds little to it.
        let folder = std::thread::spawn(move || app.map_or(Ok(None), |app| front::folder(&app, &settings)));
        return launch(move |cx| {
            cx.spawn(async move |cx| {
                let folder = cx.background_executor().spawn(async move { folder.join() }).await;
                let folder = folder.unwrap_or_else(|_| Err("The folder in front could not be read.".into()));
                let (destination, problem) = match folder {
                    Ok(Some(folder)) => (Some(folder), None),
                    Ok(None) => (choose_folder(cx).await, None),
                    Err(problem) => (choose_folder(cx).await, Some(problem)),
                };
                cx.update(|cx| match destination {
                    Some(destination) => open_overlay(destination, problem, store, runner, cx),
                    None => cx.quit(),
                });
            })
            .detach();
        });
    }
    let destination = args.destination.unwrap_or_else(|| PathBuf::from("."));
    let destination = match destination.canonicalize() {
        Ok(path) if path.is_dir() => path,
        Ok(path) => fail(&format!("{} is not a folder", recent::tilde(&path))),
        Err(error) => fail(&format!("{}: {error}", recent::tilde(&destination))),
    };
    let is_terminal = stdin().is_terminal() && stdout().is_terminal();
    if args.tui && !is_terminal {
        fail("--tui needs a terminal");
    }
    if is_terminal && (args.tui || store.settings.terminal_interface) {
        let cached = recent::load_cache(store.settings.recency);
        return match tui::run(destination, cached, &store, runner) {
            Ok(outcome) => finish(outcome),
            Err(error) => fail(&format!("the terminal: {error}")),
        };
    }
    launch(move |cx| open_overlay(destination, None, store, runner, cx));
}

fn launch(start: impl FnOnce(&mut App) + 'static) {
    gpui_kit::application().with_assets(gpui_kit::assets::Assets).run(move |cx| {
        gpui_kit::init(cx);
        start(cx);
    });
}

/// Asks for a folder when none is known. `None` if the user gives up.
async fn choose_folder(cx: &mut AsyncApp) -> Option<PathBuf> {
    let choice = cx.update(|cx| {
        cx.activate(true);
        cx.prompt_for_paths(PathPromptOptions {
            files: false,
            directories: true,
            multiple: false,
            prompt: Some("Bring here".into()),
        })
    });
    choice.await.ok()?.ok()??.pop()
}

/// Opens the window. `problem` says why the destination had to be asked for.
fn open_overlay(destination: PathBuf, problem: Option<String>, store: Store, runner: Runner, cx: &mut App) {
    let options = ui::window_options(recent::load_window_size().unwrap_or(ui::DEFAULT_SIZE), cx);
    gpui_kit::open_window(options, cx, move |window, cx| {
        cx.new(|cx| {
            let resized = Rc::new(Cell::new(None));
            let new_size = resized.clone();
            cx.observe_window_bounds(window, move |_, window, _| new_size.set(Some(window.viewport_size()))).detach();
            let tray_share = Rc::new(Cell::new(recent::load_tray_share().unwrap_or(ui::DEFAULT_TRAY_SHARE)));
            let last_share = tray_share.clone();
            let done = move |outcome, cx: &mut App| {
                let _ = recent::save_tray_share(last_share.get());
                if let Some(size) = resized.get() {
                    // Losing the size only means the next window has the previous one.
                    let _ = recent::save_window_size(size.width.into(), size.height.into());
                }
                finish(outcome);
                cx.quit();
            };
            let cached = recent::load_cache(store.settings.recency);
            let store = cx.new(|_| store);
            let mut overlay = ui::Overlay::new(destination, cached, store, runner, done, window, cx);
            overlay.tray_share = tray_share;
            if let Some(problem) = problem {
                overlay.say(problem);
            }
            overlay.load(cx);
            overlay
        })
    })
    .detach_and_log_err(cx);
    cx.activate(true);
}

fn undo(runner: &Runner) {
    let entries = runner.operator.last_run();
    if entries.is_empty() {
        println!("There is nothing to undo.");
    } else if runner.for_real {
        let outcomes = runner.operator.undo();
        println!("{}", undo_report(&outcomes));
        if outcomes.iter().any(|(_, outcome)| matches!(outcome, Err(refusal) if refusal.try_again)) {
            println!("What was left can be tried again. `bring --forget` drops it from the undo history.");
        }
        if outcomes.iter().any(|(_, outcome)| outcome.is_err()) {
            std::process::exit(1);
        }
    } else {
        println!("DRY RUN: nothing was changed.\n{}", undo_preview(&entries));
    }
}

fn forget(runner: &Runner) {
    match runner.operator.forget_last() {
        Ok(entries) if entries.is_empty() => println!("The undo history is empty."),
        Ok(entries) => println!("Dropped from the undo history:\n{}", forget_report(&entries)),
        Err(error) => fail(&format!("the undo history could not be changed: {error}")),
    }
}

fn finish(outcome: Outcome) {
    match outcome {
        Outcome::Cancelled => {}
        Outcome::DryRun(report) | Outcome::Done(report) => println!("{report}"),
        Outcome::EditSettings => match settings::open_in_editor(&settings::default_file()) {
            Ok(()) => println!("Settings: {}", settings::default_file().display()),
            Err(error) => eprintln!("bring: could not open the settings: {error}"),
        },
    }
}

fn fail(message: &str) -> ! {
    eprintln!("bring: {message}");
    std::process::exit(1);
}
