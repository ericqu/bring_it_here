//! The overlay drawn in the terminal, for those who would rather not leave it.

use crate::ops::Finished;
use crate::plan::Verb;
use crate::recent::{self, Item, Load, place, tilde};
use crate::session::{Action, Outcome, Runner, Session, UndoCheck, Zone, age_label, check_undo, size_label};
use crate::settings::{PRIVACY_SETTINGS, Store, key_label};
use ratatui::crossterm::event::{
    self, DisableBracketedPaste, EnableBracketedPaste, Event, KeyCode, KeyEvent, KeyEventKind, KeyModifiers,
};
use ratatui::crossterm::execute;
use ratatui::layout::{Constraint, Layout, Margin, Rect};
use ratatui::style::{Style, Stylize};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, BorderType, Borders, Paragraph, Wrap};
use ratatui::Frame;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::mpsc::{self, Receiver, Sender};
use std::time::Duration;
use std::{io, thread};
use tui_input::{Input, InputRequest};
use unicode_width::UnicodeWidthChar;

/// Settings can bind a tapped modifier, which a terminal does not report.
const MODIFIERS: [&str; 5] = ["shift", "ctrl", "option", "cmd", "fn"];

enum Message {
    Event(io::Result<Event>),
    /// Results of a search for files, with the number of the search.
    Load(u32, Load),
    Brought(Vec<Finished>),
    UndoChecked(UndoCheck),
    Undone(String),
}

/// Gives the terminal back, however `run` ends.
struct Screen;

impl Drop for Screen {
    fn drop(&mut self) {
        let _ = execute!(io::stdout(), DisableBracketedPaste);
        ratatui::restore();
    }
}

pub fn run(destination: PathBuf, cached: Vec<Item>, store: &Store, runner: Runner) -> io::Result<Outcome> {
    let _screen = Screen;
    let mut terminal = ratatui::try_init()?;
    // Otherwise a line break in pasted text would be an Enter, and bring files.
    execute!(io::stdout(), EnableBracketedPaste)?;
    let mut tui = Tui::new(destination, cached, store, runner);
    let events = tui.sender.clone();
    thread::spawn(move || {
        loop {
            let event = event::read();
            let is_over = event.is_err();
            if events.send(Message::Event(event)).is_err() || is_over {
                break;
            }
        }
    });
    tui.load();
    loop {
        terminal.draw(|frame| tui.draw(frame))?;
        if let Some(outcome) = tui.wait()? {
            return Ok(outcome);
        }
    }
}

struct Tui {
    session: Session,
    query: Input,
    /// The first row of the list in view.
    offset: usize,
    /// The number of the last search for files. Results of older ones are ignored.
    load: u32,
    settings_problem: Option<String>,
    sender: Sender<Message>,
    inbox: Receiver<Message>,
}

impl Tui {
    fn new(destination: PathBuf, items: Vec<Item>, store: &Store, runner: Runner) -> Self {
        let (sender, inbox) = mpsc::channel();
        Self {
            session: Session::new(destination, items, store.settings.clone(), runner),
            query: Input::default(),
            offset: 0,
            load: 0,
            settings_problem: store.problem.clone(),
            sender,
            inbox,
        }
    }

    // ---- Work ----

    fn spawn(&self, work: impl FnOnce() -> Message + Send + 'static) {
        let sender = self.sender.clone();
        // Nobody is listening any more if the interface has closed.
        thread::spawn(move || drop(sender.send(work())));
    }

    /// Streams in fresh results: the last two days quickly, then the whole period.
    fn load(&mut self) {
        self.session.loading = true;
        self.load += 1;
        let (number, sender) = (self.load, self.sender.clone());
        let results = recent::load(&self.session.settings);
        thread::spawn(move || {
            for load in results {
                if sender.send(Message::Load(number, load)).is_err() {
                    break;
                }
            }
        });
    }

    /// Refreshes the list, if it was loaded at all: it is not in tests.
    fn reload(&mut self) {
        if self.load > 0 {
            self.load();
        }
    }

    /// Waits for something to happen, and takes in all that has.
    fn wait(&mut self) -> io::Result<Option<Outcome>> {
        let first = if self.session.is_running() {
            // The progress has to be drawn meanwhile.
            self.inbox.recv_timeout(Duration::from_millis(100)).ok()
        } else {
            self.inbox.recv().ok()
        };
        let messages: Vec<_> = first.into_iter().chain(self.inbox.try_iter()).collect();
        for message in messages {
            if let Some(outcome) = self.take(message)? {
                return Ok(Some(outcome));
            }
        }
        Ok(None)
    }

    fn take(&mut self, message: Message) -> io::Result<Option<Outcome>> {
        match message {
            Message::Event(event) => match event? {
                Event::Key(key) if key.kind != KeyEventKind::Release => return Ok(self.key(key)),
                Event::Paste(text) => self.paste(&text),
                // Anything else, such as a new size, only needs drawing again.
                _ => {}
            },
            Message::Load(number, load) if number == self.load => drop(self.session.take_load(load)),
            Message::Load(..) => {}
            Message::Brought(finished) => match self.session.brought(&finished) {
                Some(outcome) => return Ok(Some(outcome)),
                None => self.reload(),
            },
            Message::UndoChecked(check) => self.session.show_undo(&check, "^Z"),
            Message::Undone(report) => {
                self.session.undone(report);
                self.reload();
            }
        }
        Ok(None)
    }

    // ---- Keys ----

    fn key(&mut self, key: KeyEvent) -> Option<Outcome> {
        let is_running = self.session.is_running();
        let keys = &self.session.settings.keybindings;
        if key.modifiers.contains(KeyModifiers::CONTROL) {
            match key.code {
                KeyCode::Char('c') if !is_running => return Some(Outcome::Cancelled),
                KeyCode::Char('c') => return self.press("escape", key),
                KeyCode::Char('o') if !is_running => return Some(Outcome::EditSettings),
                KeyCode::Char('p') if self.session.refused_text().is_some() => {
                    // Nothing changes if it fails, and the help says where to find them.
                    let _ = Command::new("/usr/bin/open").arg(PRIVACY_SETTINGS).status();
                    return None;
                }
                KeyCode::Char('z') => {
                    let action = self.session.undo();
                    return self.act(action, key);
                }
                KeyCode::Char('t') if self.session.zone != Zone::Search => {
                    let toggle_verb = keys.toggle_verb.clone();
                    return self.press(&toggle_verb, key);
                }
                _ => {}
            }
        }
        if key.modifiers.intersects(KeyModifiers::CONTROL | KeyModifiers::ALT) {
            if self.session.zone == Zone::Search && !is_running {
                self.edit(key);
            }
            return None;
        }
        let name = match key.code {
            KeyCode::Enter => "enter".into(),
            KeyCode::Esc => "escape".into(),
            KeyCode::Tab => "tab".into(),
            KeyCode::Up => "up".into(),
            KeyCode::Down => "down".into(),
            KeyCode::Left => "left".into(),
            KeyCode::Right => "right".into(),
            KeyCode::Backspace => "backspace".into(),
            KeyCode::Delete => "delete".into(),
            KeyCode::Home => "home".into(),
            KeyCode::End => "end".into(),
            KeyCode::Char(' ') if MODIFIERS.contains(&keys.choose.as_str()) => keys.choose.clone(),
            KeyCode::Char(' ') => "space".into(),
            KeyCode::Char(char) => char.to_string(),
            _ => return None,
        };
        self.press(&name, key)
    }

    fn press(&mut self, name: &str, key: KeyEvent) -> Option<Outcome> {
        let text = match key.code {
            KeyCode::Char(char) if !key.modifiers.contains(KeyModifiers::CONTROL) => Some(char.to_string()),
            _ => None,
        };
        let action = self.session.press(name, key.modifiers.contains(KeyModifiers::SHIFT), text.as_deref());
        self.act(action, key)
    }

    fn act(&mut self, action: Action, key: KeyEvent) -> Option<Outcome> {
        match action {
            Action::Draw => {}
            Action::Text => self.edit(key),
            Action::SetQuery(text) => {
                self.session.search(&text);
                self.query = Input::new(text);
            }
            Action::Finish(outcome) => return Some(outcome),
            Action::Bring(job) => self.spawn(move || Message::Brought(job.run())),
            Action::CheckUndo(operator) => self.spawn(move || Message::UndoChecked(check_undo(&operator))),
            Action::Undo(job) => self.spawn(move || Message::Undone(job.run())),
        }
        None
    }

    /// Keys of the search field, with the usual ones of a shell.
    fn edit(&mut self, key: KeyEvent) {
        let (ctrl, alt) = (key.modifiers.contains(KeyModifiers::CONTROL), key.modifiers.contains(KeyModifiers::ALT));
        let request = match key.code {
            KeyCode::Char('a') if ctrl => InputRequest::GoToStart,
            KeyCode::Char('e') if ctrl => InputRequest::GoToEnd,
            KeyCode::Char('u') if ctrl => InputRequest::DeleteFromStart,
            KeyCode::Char('k') if ctrl => InputRequest::DeleteTillEnd,
            KeyCode::Char('w') if ctrl => InputRequest::DeletePrevWord,
            KeyCode::Char('h') if ctrl => InputRequest::DeletePrevChar,
            KeyCode::Char('b') | KeyCode::Left if alt => InputRequest::GoToPrevWord,
            KeyCode::Char('f') | KeyCode::Right if alt => InputRequest::GoToNextWord,
            KeyCode::Backspace if alt => InputRequest::DeletePrevWord,
            KeyCode::Char(char) if !ctrl && !alt => InputRequest::InsertChar(char),
            KeyCode::Backspace => InputRequest::DeletePrevChar,
            KeyCode::Delete => InputRequest::DeleteNextChar,
            KeyCode::Left => InputRequest::GoToPrevChar,
            KeyCode::Right => InputRequest::GoToNextChar,
            KeyCode::Home => InputRequest::GoToStart,
            KeyCode::End => InputRequest::GoToEnd,
            _ => return,
        };
        if self.query.handle(request).is_some_and(|change| change.value) {
            self.session.search(self.query.value());
        }
    }

    fn paste(&mut self, text: &str) {
        if self.session.is_running() {
            return;
        }
        self.session.zone = Zone::Search;
        for char in text.trim().chars() {
            self.query.handle(InputRequest::InsertChar(if char.is_control() { ' ' } else { char }));
        }
        self.session.search(self.query.value());
    }

    // ---- Drawing ----

    fn draw(&mut self, frame: &mut Frame) {
        let mut notes: Vec<String> = Vec::new();
        if let Some(problem) = &self.settings_problem {
            notes.push(format!("Settings ignored, using the defaults (^O to fix): {}", problem.replace('\n', " ")));
        }
        notes.extend(self.session.message_lines());
        if let Some(text) = self.session.refused_text() {
            notes.extend([text, "  ^P opens the privacy settings.".into()]);
        }
        let area = frame.area().inner(Margin::new(1, 0));
        let [header, search, body, messages, status] = Layout::vertical([
            Constraint::Length(1),
            Constraint::Length(3),
            Constraint::Fill(1),
            Constraint::Length(notes.len() as u16),
            Constraint::Length(1),
        ])
        .areas(area);
        self.draw_header(frame, header);
        self.draw_search(frame, search);
        let [list, tray] = Layout::horizontal([Constraint::Fill(68), Constraint::Fill(32)]).spacing(1).areas(body);
        self.draw_list(frame, list);
        self.draw_tray(frame, tray);
        let notes: Vec<_> = notes.iter().map(|note| Line::from(fit(note, messages.width)).yellow()).collect();
        frame.render_widget(Paragraph::new(notes), messages);
        let line = match (self.session.progress(), self.session.confirmation()) {
            (Some(text), _) => Line::from(text),
            (None, Some(text)) => Line::from(text).yellow(),
            _ => Line::from(self.hints()).dim(),
        };
        frame.render_widget(line, status);
    }

    fn draw_header(&self, frame: &mut Frame, area: Rect) {
        let dry_run = if self.session.runner.for_real { "" } else { "DRY RUN" };
        let [title, badge] =
            Layout::horizontal([Constraint::Fill(1), Constraint::Length(dry_run.len() as u16)]).spacing(1).areas(area);
        let destination = Span::from(fit_path(&tilde(&self.session.destination), title.width.saturating_sub(9))).bold();
        let destination = if self.session.needs_confirmation() { destination.yellow() } else { destination };
        frame.render_widget(Line::from(vec!["Bring to ".dim(), destination]), title);
        frame.render_widget(dry_run.yellow(), badge);
    }

    fn draw_search(&self, frame: &mut Frame, area: Rect) {
        let has_focus = self.session.zone == Zone::Search;
        let style = if has_focus { Style::new().cyan() } else { Style::new().dim() };
        let block = Block::bordered().border_type(BorderType::Rounded).border_style(style);
        let inner = block.inner(area).inner(Margin::new(1, 0));
        frame.render_widget(block, area);
        if self.query.value().is_empty() {
            frame.render_widget("Search, or filter with type:pdf  >10mb  added:today".dim(), inner);
        }
        // One column is kept for the cursor after the last character.
        let scroll = self.query.visual_scroll(inner.width.saturating_sub(1).into());
        frame.render_widget(Paragraph::new(self.query.value()).scroll((0, scroll as u16)), inner);
        if has_focus && !self.session.is_running() && !inner.is_empty() {
            let column = self.query.visual_cursor().saturating_sub(scroll) as u16;
            frame.set_cursor_position((inner.x + column.min(inner.width - 1), inner.y));
        }
    }

    fn draw_list(&mut self, frame: &mut Frame, area: Rect) {
        if let Some(text) = self.session.empty_text() {
            frame.render_widget(Paragraph::new(text.dim()).wrap(Wrap { trim: true }), area);
            return;
        }
        let height = usize::from(area.height);
        let (count, highlighted) = (self.session.visible.len(), self.session.highlighted);
        self.offset = self
            .offset
            .min(count.saturating_sub(height))
            .max((highlighted + 1).saturating_sub(height))
            .min(highlighted);
        for (line, row) in area.rows().zip(self.offset..count) {
            self.draw_row(frame, line, row);
        }
    }

    fn draw_row(&self, frame: &mut Frame, area: Rect, row: usize) {
        // Without room for the folder, the name matters more.
        let folder_width = if area.width < 60 { Constraint::Length(0) } else { Constraint::Fill(2) };
        let [marker, verb, name, size, folder, age] = Layout::horizontal([
            Constraint::Length(1),
            Constraint::Length(4),
            Constraint::Fill(3),
            Constraint::Length(8),
            folder_width,
            Constraint::Length(8),
        ])
        .spacing(1)
        .areas(area);
        let item = &self.session.items[self.session.visible[row]];
        let is_highlighted = row == self.session.highlighted && self.session.zone != Zone::Tray;
        if is_highlighted {
            frame.render_widget("›".cyan().bold(), marker);
        }
        if let Some(chosen) = self.session.verb_of(&item.path) {
            frame.render_widget(verb_label(chosen), verb);
        }
        let label = if item.is_dir && !item.is_bundle() { format!("{}/", item.name) } else { item.name.clone() };
        let label = Span::from(fit(&label, name.width));
        frame.render_widget(if is_highlighted { label.bold() } else { label }, name);
        if !item.is_dir {
            frame.render_widget(Line::from(size_label(item.size)).right_aligned().dim(), size);
        }
        let parent = place(item.path.parent().unwrap_or(Path::new("/")));
        frame.render_widget(fit_path(&parent, folder.width).dim(), folder);
        let since = age_label(self.session.clock.now - item.date);
        frame.render_widget(Line::from(since).right_aligned().dim(), age);
        if is_highlighted && self.session.zone == Zone::List {
            frame.buffer_mut().set_style(area, Style::new().reversed());
        }
    }

    fn draw_tray(&self, frame: &mut Frame, area: Rect) {
        let block = Block::new().borders(Borders::LEFT).border_style(Style::new().dim());
        let inner = block.inner(area).inner(Margin::new(1, 0));
        frame.render_widget(block, area);
        let [title, rows] = Layout::vertical([Constraint::Length(1), Constraint::Fill(1)]).areas(inner);
        frame.render_widget(self.session.tray_title().dim(), title);
        if self.session.tray.is_empty() {
            let text = Paragraph::new(self.session.empty_tray_text().dim());
            frame.render_widget(text.wrap(Wrap { trim: true }), rows);
            return;
        }
        let mut lines = Vec::new();
        let mut last_shown = 0;
        for (position, entry) in self.session.tray.iter().enumerate() {
            let is_highlighted = self.session.zone == Zone::Tray && position == self.session.tray_highlighted;
            let name = Span::from(fit(&entry.item.name, rows.width.saturating_sub(5)));
            let line = Line::from(vec![verb_label(entry.verb), " ".into(), name]);
            lines.push(if is_highlighted { line.reversed() } else { line });
            let note = self.session.note(position).map(|note| fit(&note, rows.width.saturating_sub(5)));
            lines.extend(note.map(|note| Line::from(format!("     {note}")).yellow()));
            if is_highlighted {
                last_shown = lines.len();
            }
        }
        let scroll = last_shown.saturating_sub(rows.height.into());
        frame.render_widget(Paragraph::new(lines).scroll((scroll as u16, 0)), rows);
    }

    fn hints(&self) -> String {
        let keys = &self.session.settings.keybindings;
        // What stands in for a tapped modifier.
        let label = |key: &str, instead: &str| {
            if MODIFIERS.contains(&key) { instead.to_string() } else { key_label(key) }
        };
        let (choose, switch) = (label(&keys.choose, "Space"), label(&keys.toggle_verb, "^T"));
        match self.session.zone {
            Zone::Search => "Tab complete   ↓ list   Enter bring   Esc close   ^Z undo   ^O settings".into(),
            Zone::List => format!("{choose} choose   {switch} Copy/Move   → tray   Enter bring   Esc close"),
            Zone::Tray => format!("{switch} Copy/Move   {choose} remove   ← list   Enter bring   Esc close"),
        }
    }
}

fn verb_label(verb: Verb) -> Span<'static> {
    match verb {
        Verb::Copy => verb.label().cyan(),
        Verb::Move => verb.label().magenta(),
    }
}

/// The text cut to so many columns. Control characters, which a file's name may have,
/// are left out: they could give orders to the terminal.
fn fit(text: &str, width: u16) -> String {
    let columns = |char: char| char.width().unwrap_or(0);
    let text: String = text.chars().filter(|char| !char.is_control()).collect();
    if text.chars().map(columns).sum::<usize>() <= width.into() {
        return text;
    }
    let mut left = usize::from(width).saturating_sub(1);
    let mut cut: String = text
        .chars()
        .take_while(|char| {
            let fits = columns(*char) <= left;
            left = left.saturating_sub(columns(*char));
            fits
        })
        .collect();
    if width > 0 {
        cut.push('…');
    }
    cut
}

/// Like `fit`, but keeps the end, which says the most about a folder.
fn fit_path(path: &str, width: u16) -> String {
    let reversed = |text: &str| text.chars().rev().collect::<String>();
    reversed(&fit(&reversed(path), width))
}

#[cfg(test)]
#[path = "tui_tests.rs"]
mod tests;
