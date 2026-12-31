//! What the window and the terminal interface share: the list, the tray, and what keys do.

use crate::ops::{Entry, Fate, Finished, Operator, bring_report, check, forget_report, undo_preview, undo_report};
use crate::plan::{Planned, Step, Verb, dry_run_report, plan};
use crate::recent::{Item, Load, shown, sort_recent, tilde};
use crate::search::{Clock, complete, search};
use crate::settings::{OnCollision, Recency, Settings, key_name};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

/// Where the keys go. `Space` is text in the search field and a command elsewhere.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Zone {
    Search,
    List,
    Tray,
}

pub enum Outcome {
    Cancelled,
    /// Open the settings file in an editor.
    EditSettings,
    /// What would have been done.
    DryRun(String),
    /// What was done.
    Done(String),
}

/// What carries out the tray, and whether it really does.
#[derive(Clone)]
pub struct Runner {
    pub operator: Operator,
    pub for_real: bool,
}

/// What the interface has to do after a key.
pub enum Action {
    /// Nothing more than drawing again.
    Draw,
    /// Leave the key to the search field.
    Text,
    /// Put this in the search field.
    SetQuery(String),
    Finish(Outcome),
    /// Run it in the background, then call `brought`.
    Bring(Job),
    /// Call `check_undo` in the background, then `show_undo`.
    CheckUndo(Operator),
    /// Run it in the background, then call `undone`.
    Undo(UndoJob),
}

/// Something that the next press of the same key will do.
enum Pending {
    /// Bring exactly this, after the question was read.
    Bring { planned: Vec<Planned>, question: String },
    Undo,
    /// Drop an operation that cannot be undone from the history.
    Forget,
}

/// Items being brought, or taken back, in the background.
struct Running {
    done: Arc<AtomicUsize>,
    /// Zero for an undo.
    total: usize,
    stop: Arc<AtomicBool>,
}

pub struct Job {
    operator: Operator,
    planned: Vec<Planned>,
    on_collision: OnCollision,
    done: Arc<AtomicUsize>,
    stop: Arc<AtomicBool>,
}

impl Job {
    pub fn run(self) -> Vec<Finished> {
        let on_item = |count| self.done.store(count, Ordering::Relaxed);
        self.operator.bring(&self.planned, self.on_collision, &self.stop, on_item)
    }
}

/// Undoes the last operation, or only drops it from the history.
pub struct UndoJob {
    operator: Operator,
    forget: bool,
}

impl UndoJob {
    /// Returns what to tell the user.
    pub fn run(self) -> String {
        if !self.forget {
            return format!("Undone:\n{}", undo_report(&self.operator.undo()));
        }
        match self.operator.forget_last() {
            Ok(entries) => format!("Dropped from the undo history:\n{}", forget_report(&entries)),
            Err(error) => format!("The undo history could not be changed: {error}"),
        }
    }
}

/// What undoing the last operation would do.
pub struct UndoCheck {
    entries: Vec<Entry>,
    preview: String,
    is_possible: bool,
}

/// Reads files, so run it in the background.
pub fn check_undo(operator: &Operator) -> UndoCheck {
    let entries = operator.last_run();
    let is_possible = entries.iter().map(check).filter(Result::is_ok).count() > 0;
    UndoCheck { preview: undo_preview(&entries), entries, is_possible }
}

pub struct TrayItem {
    pub item: Item,
    pub verb: Verb,
}

pub struct Session {
    pub destination: PathBuf,
    pub settings: Settings,
    pub runner: Runner,
    pub items: Vec<Item>,
    /// Indices into `items` that match the search, in display order.
    pub visible: Vec<usize>,
    pub highlighted: usize,
    /// Until the first key or click, the highlight stays on the newest item.
    pub touched: bool,
    pub tray: Vec<TrayItem>,
    pub tray_highlighted: usize,
    /// What the tray would do, refreshed whenever it changes.
    planned: Vec<Planned>,
    pub zone: Zone,
    /// The text of the search field.
    query: String,
    running: Option<Running>,
    pending: Option<Pending>,
    /// The result of the last action, until the next key.
    pub message: Option<String>,
    pub loading: bool,
    /// Why the list may be out of date, until the next search for files.
    list_problem: Option<String>,
    /// The drives that were not searched, and why.
    drive_problems: Vec<String>,
    /// The home folders and cloud drives that macOS does not allow to be read.
    refused_places: Vec<String>,
    /// The app that has or lacks the permissions.
    permission_holder: Option<String>,
    /// Recent items that are not listed because they are in the destination already.
    here: Vec<Item>,
    /// Whether macOS is probably asking for permission.
    asking: bool,
    /// Whether the user searched, moved or clicked to get to the highlighted item. Without
    /// that, it is only where the highlight happens to be.
    pointed: bool,
    pub clock: Clock,
}

impl Session {
    pub fn new(destination: PathBuf, items: Vec<Item>, settings: Settings, runner: Runner) -> Self {
        let mut session = Self {
            destination,
            settings,
            runner,
            items: Vec::new(),
            visible: Vec::new(),
            highlighted: 0,
            touched: false,
            tray: Vec::new(),
            tray_highlighted: 0,
            planned: Vec::new(),
            zone: Zone::Search,
            query: String::new(),
            running: None,
            pending: None,
            message: None,
            loading: false,
            list_problem: None,
            drive_problems: Vec::new(),
            refused_places: Vec::new(),
            permission_holder: None,
            here: Vec::new(),
            asking: false,
            pointed: false,
            clock: Clock::read(),
        };
        session.set_items(items);
        session
    }

    // ---- List ----

    /// Takes in results of a search for files. Returns whether they were the last.
    pub fn take_load(&mut self, load: Load) -> bool {
        match load {
            Load::Part(items) => {
                self.add_items(items);
                false
            }
            Load::Asking => {
                self.asking = true;
                false
            }
            Load::All(found) => {
                (self.loading, self.asking) = (false, false);
                // The items listed before are better than none.
                if found.home_problem.is_some() { self.add_items(found.items) } else { self.set_items(found.items) }
                self.list_problem = found.home_problem;
                self.drive_problems = found.drive_problems;
                self.refused_places = found.refused_places;
                self.permission_holder = found.permission_holder;
                true
            }
        }
    }

    /// Adds the first fresh results to the ones already listed.
    fn add_items(&mut self, mut fresh: Vec<Item>) {
        fresh.append(&mut self.items.clone());
        fresh.append(&mut self.here.clone());
        self.set_items(fresh);
    }

    pub fn set_items(&mut self, mut items: Vec<Item>) {
        let before = self.current().map(|item| item.path.clone());
        let keep = before.clone().filter(|_| self.touched);
        // Bringing these would do nothing, or put a folder inside itself.
        items.retain(|item| !self.destination.starts_with(&item.path));
        self.here = items.extract_if(.., |item| item.path.parent() == Some(&self.destination)).collect();
        sort_recent(&mut self.here);
        sort_recent(&mut items);
        self.items = items;
        self.refilter(keep.as_deref());
        if self.current().map(|item| &item.path) != before.as_ref() {
            self.pointed = false;
            // The question was about another item.
            if self.tray.is_empty() && matches!(self.pending, Some(Pending::Bring { .. })) {
                self.pending = None;
            }
        }
    }

    /// Follows a change of the search field.
    pub fn search(&mut self, query: &str) {
        self.touched = true;
        self.pointed = true;
        self.forget_pending();
        self.query = query.into();
        self.refilter(None);
    }

    /// Applies the search, keeping the highlight on `keep` if it still matches.
    fn refilter(&mut self, keep: Option<&Path>) {
        self.visible = search(&self.items, &self.query, self.clock);
        self.highlighted = keep
            .and_then(|path| self.visible.iter().position(|ix| self.items[*ix].path == path))
            .unwrap_or(0);
    }

    pub fn current(&self) -> Option<&Item> {
        self.visible.get(self.highlighted).map(|ix| &self.items[*ix])
    }

    /// Why the list is empty, if it is.
    pub fn empty_text(&self) -> Option<String> {
        match (self.visible.is_empty(), self.loading) {
            (false, _) => None,
            (true, true) => Some("Looking for recent files…".into()),
            (true, false) => {
                let reasons = self.here_text().into_iter().chain(self.period_text()).chain(self.drive_problems.iter().cloned());
                Some(["Nothing matches.".to_string()].into_iter().chain(reasons).collect::<Vec<_>>().join("\n"))
            }
        }
    }

    /// What is missing for lack of permission. It belongs to the app that started `bring`,
    /// which few people expect, so the text names that app.
    pub fn refused_text(&self) -> Option<String> {
        let app = self.permission_holder.as_deref().unwrap_or("the app that started bring");
        let (are, them) = match self.refused_places.len() {
            0 => return None,
            1 => ("is", "it"),
            _ => ("are", "them"),
        };
        let places = self.refused_places.join(", ");
        Some(format!("{places} {are} not listed: macOS does not allow {app} to read {them}."))
    }

    /// What would match if it were not in the destination already.
    fn here_text(&self) -> Option<String> {
        match search(&self.here, &self.query, self.clock).as_slice() {
            [] => None,
            [one] => Some(format!("{} is already in this folder.", shown(&self.here[*one].name))),
            several => Some(format!("{} recent items that match are already in this folder.", several.len())),
        }
    }

    /// Which files are listed, unless all are.
    fn period_text(&self) -> Option<String> {
        let settings = &self.settings;
        let verb = match settings.recency {
            Recency::DateAdded => "added",
            Recency::DateModified => "modified",
            Recency::DateCreated => "created",
        };
        let period = if settings.days == 1 { "day".into() } else { format!("{} days", settings.days) };
        (!settings.all_files).then(|| {
            format!("Only files {verb} in the last {period} are listed. To list all files, change the search settings.")
        })
    }

    // ---- Keys ----

    /// Takes a key by its name in the settings. `text` is what it types, if anything.
    /// Shortcuts such as ⌘Z are not for here: they differ between the interfaces.
    pub fn press(&mut self, key: &str, shift: bool, text: Option<&str>) -> Action {
        if let Some(running) = &self.running {
            if key == "escape" {
                running.stop.store(true, Ordering::Relaxed);
            }
            return Action::Draw;
        }
        self.touched = true;
        if key == "enter" {
            return self.enter();
        }
        self.pointed = true;
        self.forget_pending();
        let keys = &self.settings.keybindings;
        let (choose, toggle_verb) = (key_name(key) == keys.choose, key_name(key) == keys.toggle_verb);
        match (key, self.zone) {
            ("escape", _) => return Action::Finish(Outcome::Cancelled),
            ("tab", Zone::Search) => return self.complete(),
            ("tab", _) => self.zone = Zone::Search,
            ("down", Zone::Search) => self.go_to(Zone::List),
            ("up", Zone::Search) => {}
            ("up", Zone::List) if self.highlighted == 0 => self.zone = Zone::Search,
            ("down" | "up", Zone::List) => self.step_list(key == "down", shift),
            ("down", Zone::Tray) => {
                self.tray_highlighted = (self.tray_highlighted + 1).min(self.tray.len().saturating_sub(1));
            }
            ("up", Zone::Tray) => self.tray_highlighted = self.tray_highlighted.saturating_sub(1),
            ("right", Zone::List) if !self.tray.is_empty() => self.go_to(Zone::Tray),
            ("left", Zone::Tray) => self.go_to(Zone::List),
            (_, Zone::List) if choose => self.toggle_item(self.highlighted),
            (_, Zone::List) if toggle_verb => self.switch_highlighted(),
            (_, Zone::Tray) if toggle_verb => self.switch_verb(self.tray_highlighted),
            (_, Zone::Tray) if choose || key == "backspace" || key == "delete" => self.remove(self.tray_highlighted),
            (_, Zone::Search) => return Action::Text,
            // Any other character goes back to the search and is typed there.
            _ => {
                self.zone = Zone::Search;
                if let Some(text) = text.filter(|text| !text.chars().any(char::is_control)) {
                    return Action::SetQuery(format!("{}{text}", self.query));
                }
            }
        }
        Action::Draw
    }

    pub fn go_to(&mut self, zone: Zone) {
        if zone != Zone::List || !self.visible.is_empty() {
            self.zone = zone;
        }
    }

    fn complete(&self) -> Action {
        let names: Vec<_> = self.visible.iter().map(|ix| self.items[*ix].name.as_str()).collect();
        let highlighted = self.current().map(|item| item.name.as_str());
        complete(&self.query, &names, highlighted, self.clock).map_or(Action::Draw, Action::SetQuery)
    }

    fn step_list(&mut self, down: bool, extend: bool) {
        if extend {
            self.add(self.highlighted, self.settings.default_verb);
        }
        self.highlighted = if down {
            (self.highlighted + 1).min(self.visible.len().saturating_sub(1))
        } else {
            self.highlighted.saturating_sub(1)
        };
        if extend {
            self.add(self.highlighted, self.settings.default_verb);
        }
    }

    pub fn forget_pending(&mut self) {
        self.pending = None;
        self.message = None;
    }

    // ---- Tray ----

    pub fn verb_of(&self, path: &Path) -> Option<Verb> {
        self.position_in_tray(path).map(|position| self.tray[position].verb)
    }

    fn position_in_tray(&self, path: &Path) -> Option<usize> {
        self.tray.iter().position(|entry| entry.item.path == path)
    }

    fn add(&mut self, row: usize, verb: Verb) {
        let Some(item) = self.visible.get(row).map(|ix| self.items[*ix].clone()) else { return };
        if self.position_in_tray(&item.path).is_none() {
            self.tray.push(TrayItem { item, verb });
            self.replan();
        }
    }

    pub fn toggle_item(&mut self, row: usize) {
        if self.is_running() {
            return;
        }
        self.pointed = true;
        let Some(ix) = self.visible.get(row) else { return };
        match self.position_in_tray(&self.items[*ix].path) {
            Some(position) => {
                self.tray.remove(position);
                self.replan();
            }
            None => self.add(row, self.settings.default_verb),
        }
    }

    /// In the list: switch a chosen item, or choose it with the other verb.
    fn switch_highlighted(&mut self) {
        match self.current().and_then(|item| self.position_in_tray(&item.path)) {
            Some(position) => self.switch_verb(position),
            None => self.add(self.highlighted, self.settings.default_verb.other()),
        }
    }

    pub fn switch_verb(&mut self, position: usize) {
        if self.is_running() {
            return;
        }
        if let Some(entry) = self.tray.get_mut(position) {
            entry.verb = entry.verb.other();
            self.replan();
        }
    }

    pub fn remove(&mut self, position: usize) {
        if self.is_running() {
            return;
        }
        if position < self.tray.len() {
            self.tray.remove(position);
            self.replan();
        }
        if self.tray.is_empty() && self.zone == Zone::Tray {
            self.go_to(Zone::List);
        }
    }

    pub fn replan(&mut self) {
        self.pending = None;
        self.tray_highlighted = self.tray_highlighted.min(self.tray.len().saturating_sub(1));
        let chosen: Vec<_> = self.tray.iter().map(|entry| (entry.item.path.clone(), entry.verb)).collect();
        self.planned = plan(&chosen, &self.destination, self.settings.on_collision);
    }

    /// What is unusual about bringing a tray item.
    pub fn note(&self, position: usize) -> Option<String> {
        match &self.planned[position].step {
            Step::Bring { to, renamed: true } => {
                Some(format!("as {}", name_of(to)))
            }
            Step::Bring { .. } => None,
            Step::Skip(reason) => Some(format!("skipped: {reason}")),
        }
    }

    pub fn tray_title(&self) -> String {
        match self.tray.len() {
            0 => "Bringing here".into(),
            count => format!("Bringing here ({count})"),
        }
    }

    pub fn empty_tray_text(&self) -> &'static str {
        match self.settings.default_verb {
            Verb::Copy => "Nothing chosen: Enter copies the highlighted item.",
            Verb::Move => "Nothing chosen: Enter moves the highlighted item.",
        }
    }

    // ---- Bringing ----

    /// Some folders, such as the Desktop, are rarely where files should go.
    pub fn needs_confirmation(&self) -> bool {
        self.settings.needs_confirmation(&self.destination)
    }

    fn enter(&mut self) -> Action {
        let planned = if self.tray.is_empty() {
            let Some(item) = self.current() else { return Action::Draw };
            let only = [(item.path.clone(), self.settings.default_verb)];
            plan(&only, &self.destination, self.settings.on_collision)
        } else {
            self.planned.clone()
        };
        let is_confirmed = matches!(&self.pending, Some(Pending::Bring { planned: asked, .. }) if *asked == planned);
        self.forget_pending();
        if self.runner.for_real && planned.iter().all(|item| matches!(item.step, Step::Skip(_))) {
            self.message = Some(format!("Nothing was brought.\n{}", skipped_lines(&planned)));
            return Action::Draw;
        }
        if !is_confirmed && let Some(question) = self.question(&planned) {
            self.pending = Some(Pending::Bring { planned, question });
            return Action::Draw;
        }
        if !self.runner.for_real {
            return Action::Finish(Outcome::DryRun(dry_run_report(&planned, &self.destination)));
        }
        let running = Running { done: Arc::default(), total: planned.len(), stop: Arc::default() };
        let job = Job {
            operator: self.runner.operator.clone(),
            planned,
            on_collision: self.settings.on_collision,
            done: running.done.clone(),
            stop: running.stop.clone(),
        };
        self.running = Some(running);
        Action::Bring(job)
    }

    /// What to ask before bringing this, if a second `Enter` is needed.
    fn question(&self, planned: &[Planned]) -> Option<String> {
        let (mut what, mut reason) = ("items".to_string(), "");
        let mut is_needed = self.needs_confirmation();
        // The tray shows its items and their new names. The highlighted item shows neither.
        if let (true, [Planned { from, step: Step::Bring { to, renamed }, .. }]) = (self.tray.is_empty(), planned) {
            what = name_of(from);
            // A dry run changes nothing, and reports the new name.
            is_needed |= self.runner.for_real && (*renamed || !self.pointed);
            if *renamed {
                what = format!("{what} as {}", name_of(to));
                reason = " (that name is taken)";
            }
        }
        let place = if self.needs_confirmation() { format!(" to {}", tilde(&self.destination)) } else { String::new() };
        is_needed.then(|| format!("Press Enter again to bring {what}{place}{reason}."))
    }

    /// The end, if all went well. Otherwise says what did not, and keeps those items:
    /// the list should then be loaded again.
    pub fn brought(&mut self, finished: &[Finished]) -> Option<Outcome> {
        let total = self.running.take().map_or(0, |running| running.total);
        let report = bring_report(finished, &self.destination);
        let is_brought = |item: &Finished| matches!(item.fate, Fate::Brought { .. });
        if finished.len() == total && finished.iter().all(Finished::is_clean) && finished.iter().any(is_brought) {
            return Some(Outcome::Done(report));
        }
        let is_settled = |path: &Path| finished.iter().any(|item| item.from == path && is_brought(item));
        self.tray.retain(|entry| !is_settled(&entry.item.path));
        self.replan();
        let stopped = if finished.len() < total { "Stopped. " } else { "" };
        self.message = Some(format!("{stopped}{report}"));
        None
    }

    // ---- Undo ----

    /// The first press says what would be undone, and the second does it.
    pub fn undo(&mut self) -> Action {
        if self.running.is_some() {
            return Action::Draw;
        }
        self.touched = true;
        let pending = self.pending.take();
        self.forget_pending();
        let operator = self.runner.operator.clone();
        let forget = match pending {
            Some(Pending::Undo) => false,
            Some(Pending::Forget) => true,
            _ => return Action::CheckUndo(operator),
        };
        self.running = Some(Running { done: Arc::default(), total: 0, stop: Arc::default() });
        Action::Undo(UndoJob { operator, forget })
    }

    /// `key` is the shortcut that the interface has for undo.
    pub fn show_undo(&mut self, check: &UndoCheck, key: &str) {
        // The answer can come after another key has started something.
        if self.is_running() {
            return;
        }
        let Some(entry) = check.entries.first() else {
            self.message = Some("There is nothing to undo.".into());
            return;
        };
        let next = match (check.is_possible, self.runner.for_real) {
            (false, false) => "It cannot be undone".to_string(),
            (false, true) => format!("It cannot be undone. Press {key} again to drop it from the undo history"),
            (true, false) => "Dry run: undoing it".to_string(),
            (true, true) => format!("Press {key} again to undo it"),
        };
        let age = match age_label(Clock::read().now - entry.at) {
            age if age == "just now" => age,
            age => format!("{age} ago"),
        };
        self.message = Some(format!("Last brought {age}. {next}:\n{}", check.preview));
        self.pending = match (self.runner.for_real, check.is_possible) {
            (false, _) => None,
            (true, true) => Some(Pending::Undo),
            (true, false) => Some(Pending::Forget),
        };
    }

    /// The list should be loaded again after this.
    pub fn undone(&mut self, report: String) {
        self.running = None;
        self.message = Some(report);
        self.replan();
    }

    // ---- Status ----

    pub fn is_running(&self) -> bool {
        self.running.is_some()
    }

    pub fn progress(&self) -> Option<String> {
        let running = self.running.as_ref()?;
        let done = running.done.load(Ordering::Relaxed);
        Some(match running.total {
            0 => "Undoing…".into(),
            _ if running.stop.load(Ordering::Relaxed) => "Stopping after this item…".into(),
            total => format!("Bringing {} of {total}…   Esc stop after this item", (done + 1).min(total)),
        })
    }

    /// What a second `Enter` will do, when it is needed.
    pub fn confirmation(&self) -> Option<String> {
        match &self.pending {
            Some(Pending::Bring { question, .. }) => Some(question.clone()),
            _ => None,
        }
    }

    /// What is wrong with the list, then the message, cut to a few lines.
    pub fn message_lines(&self) -> Vec<String> {
        const SHOWN: usize = 6;
        let message = self.message.as_deref().unwrap_or_default();
        let hidden = message.lines().count().saturating_sub(SHOWN);
        let more = (hidden > 0).then(|| format!("  … and {hidden} more"));
        let asking = self.asking.then(|| {
            "If macOS asks about Downloads, iCloud Drive or another place: bring needs it to list and copy your files there.".into()
        });
        self.list_problem.iter().cloned().chain(asking).chain(message.lines().take(SHOWN).map(String::from)).chain(more).collect()
    }
}

/// The last part of a path, as it can be shown.
fn name_of(path: &Path) -> String {
    shown(&path.file_name().unwrap_or_default().to_string_lossy())
}

fn skipped_lines(planned: &[Planned]) -> String {
    let line = |item: &Planned| match &item.step {
        Step::Skip(reason) => Some(format!("  skipped  {}  ({reason})", tilde(&item.from))),
        Step::Bring { .. } => None,
    };
    planned.iter().filter_map(line).collect::<Vec<_>>().join("\n")
}

pub fn size_label(bytes: u64) -> String {
    match bytes as f64 {
        size if size < 1e3 => format!("{bytes} B"),
        size if size < 1e6 => format!("{:.0} KB", size / 1e3),
        size if size < 1e9 => format!("{:.1} MB", size / 1e6),
        size => format!("{:.1} GB", size / 1e9),
    }
}

pub fn age_label(seconds: i64) -> String {
    match seconds {
        ..60 => "just now".into(),
        60..3_600 => format!("{} min", seconds / 60),
        3_600..86_400 => format!("{} h", seconds / 3_600),
        _ => format!("{} d", seconds / 86_400),
    }
}

#[cfg(test)]
#[path = "session_tests.rs"]
mod tests;
