//! The overlay: a search field, the recent items, and the tray of things to bring.

use crate::plan::Verb;
use crate::recent::{self, Item, place, tilde};
use crate::session::{Action, Outcome, Runner, Session, Zone, age_label, check_undo, size_label};
use crate::settings::{PRIVACY_SETTINGS, Settings, Store, key_label, key_name};
use crate::settings_ui::{PanelEvent, SettingsPanel, font_family};
use gpui_kit::base::InteractiveElementExt as _;
use gpui_kit::component::resizable::resize_handle;
use gpui_kit::component::button::Button;
use gpui_kit::component::{ActiveTheme, Sizable as _, Theme};
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::prelude::*;
use gpui_kit::{
    App, Axis, Context, Div, DragMoveEvent, Empty, Entity, FocusHandle, Focusable, FontWeight, Hsla, Keystroke, MouseDownEvent, ScrollStrategy,
    Pixels, SharedString, Size, Stateful, Subscription, Task, TitlebarOptions, UniformListScrollHandle, Window, WindowBounds,
    WindowKind, WindowOptions, Bounds, div, point, px, rems, size, svg, uniform_list,
};
use std::cell::Cell;
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::Duration;

pub const DEFAULT_SIZE: (f32, f32) = (860., 500.);
const MIN_SIZE: (f32, f32) = (560., 300.);
/// The part of the width that the tray takes at first.
pub const DEFAULT_TRAY_SHARE: f32 = 0.3;
/// The narrowest that the list and the tray can get.
const MIN_COLUMN: Pixels = px(170.);
/// The space between them, with the divider in the middle.
const GUTTER: Pixels = px(13.);

/// Marks the drag of the divider between the list and the tray.
struct DividerDrag;

/// A floating window that can be resized, but shows no title bar.
pub fn window_options(wanted: (f32, f32), cx: &App) -> WindowOptions {
    let screen = cx.primary_display().map(|display| display.bounds().size);
    let limit = |wanted: f32, min: f32, screen: Option<Pixels>| {
        px(wanted).min(screen.unwrap_or(Pixels::MAX)).max(px(min))
    };
    let window: Size<Pixels> = size(
        limit(wanted.0, MIN_SIZE.0, screen.map(|screen| screen.width)),
        limit(wanted.1, MIN_SIZE.1, screen.map(|screen| screen.height)),
    );
    WindowOptions {
        window_bounds: Some(WindowBounds::Windowed(Bounds::centered(None, window, cx))),
        window_min_size: Some(size(px(MIN_SIZE.0), px(MIN_SIZE.1))),
        // macOS only lets windows with a title bar be resized, so it has one that is
        // transparent, with its buttons out of view.
        titlebar: Some(TitlebarOptions {
            title: None,
            appears_transparent: true,
            traffic_light_position: Some(point(px(-200.), px(6.))),
        }),
        is_resizable: true,
        is_minimizable: false,
        kind: WindowKind::PopUp,
        ..Default::default()
    }
}

type OnDone = Rc<dyn Fn(Outcome, &mut App)>;

pub struct Overlay {
    session: Session,
    store: Entity<Store>,
    /// The settings screen, while it is open.
    panel: Option<(Entity<SettingsPanel>, Subscription)>,
    /// The settings the listed items were found with.
    listed_with: Settings,
    load_task: Option<Task<()>>,
    /// Draws the progress while items are being brought.
    progress_task: Option<Task<()>>,
    /// The part of the width that the tray takes. Shared, to be remembered at the end.
    pub tray_share: Rc<Cell<f32>>,
    /// A click happened while `⇧` was down, so releasing it is not a tap.
    shift_clicked: bool,
    query: Entity<InputState>,
    list_focus: FocusHandle,
    scroll: UniformListScrollHandle,
    on_done: OnDone,
    _subscriptions: Vec<Subscription>,
}

impl Overlay {
    pub fn new(
        destination: PathBuf,
        items: Vec<Item>,
        store: Entity<Store>,
        runner: Runner,
        on_done: impl Fn(Outcome, &mut App) + 'static,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let query = cx.new(|cx| InputState::new(window, cx).placeholder("Search, or filter with type:pdf  >10mb  added:today"));
        query.focus_handle(cx).focus(window, cx);
        let input_events = cx.subscribe(&query, |this, _, event: &InputEvent, cx| match event {
            InputEvent::Change => {
                this.session.search(&this.query.read(cx).value());
                this.show_highlighted(cx);
            }
            InputEvent::Focus => {
                this.session.zone = Zone::Search;
                cx.notify();
            }
            _ => {}
        });
        // Interceptors run before the search field's own bindings for Tab, Enter and arrows.
        let this = cx.weak_entity();
        let own_window = window.window_handle();
        let keys = cx.intercept_keystrokes(move |event, window, cx| {
            if window.window_handle() != own_window {
                return;
            }
            let handled = this.update(cx, |this, cx| this.key(&event.keystroke, window, cx));
            if handled.unwrap_or(false) {
                cx.stop_propagation();
            }
        });
        let settings = store.read(cx).settings.clone();
        let changes = cx.observe(&store, |this, store, cx| {
            this.session.settings = store.read(cx).settings.clone();
            this.session.replan();
            this.apply_font(cx);
            cx.notify();
        });
        let overlay = Self {
            listed_with: settings.clone(),
            session: Session::new(destination, items, settings, runner),
            store,
            panel: None,
            load_task: None,
            progress_task: None,
            tray_share: Rc::new(Cell::new(DEFAULT_TRAY_SHARE)),
            shift_clicked: false,
            query,
            list_focus: cx.focus_handle(),
            scroll: UniformListScrollHandle::new(),
            on_done: Rc::new(on_done),
            _subscriptions: vec![input_events, keys, changes],
        };
        overlay.apply_font(cx);
        overlay
    }

    /// Streams in fresh results: the last two days quickly, then the whole period.
    pub fn load(&mut self, cx: &mut Context<Self>) {
        self.session.loading = true;
        self.listed_with = self.session.settings.clone();
        let mut results = recent::load(&self.session.settings);
        // Replacing the task drops one that is still using older settings.
        self.load_task = Some(cx.spawn(async move |this, cx| {
            loop {
                let next = cx.background_executor().spawn(async move { (results.recv(), results) });
                let (Ok(load), rest) = next.await else { break };
                results = rest;
                let is_last = this.update(cx, |this, cx| {
                    let is_last = this.session.take_load(load);
                    this.show_highlighted(cx);
                    is_last
                });
                if is_last.unwrap_or(true) {
                    break;
                }
            }
        }));
    }

    /// Refreshes the list, if it was loaded at all: it is not in tests.
    fn reload(&mut self, cx: &mut Context<Self>) {
        if self.load_task.is_some() {
            self.load(cx);
        }
    }

    fn show_highlighted(&mut self, cx: &mut Context<Self>) {
        self.scroll.scroll_to_item(self.session.highlighted, ScrollStrategy::Center);
        cx.notify();
    }

    /// Sizes are relative to the theme's, in which file names are `text_sm`: 7/8 of it.
    fn apply_font(&self, cx: &mut Context<Self>) {
        let family = font_family(&self.session.settings, cx);
        let size = px(self.session.settings.font_size as f32 / 0.875);
        if cx.theme().font_family != family || cx.theme().font_size != size {
            Theme::update(cx, |theme| {
                theme.font_family = family;
                theme.font_size = size;
            });
        }
    }

    // ---- Settings ----

    fn open_settings(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let panel = cx.new(|cx| SettingsPanel::new(self.store.clone(), window, cx));
        let events = cx.subscribe_in(&panel, window, |this, _, event, window, cx| match event {
            PanelEvent::Close => this.close_settings(window, cx),
            PanelEvent::EditFile => (this.on_done.clone())(Outcome::EditSettings, cx),
        });
        self.panel = Some((panel, events));
        cx.notify();
    }

    fn close_settings(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.panel = None;
        self.focus_search(window, cx);
        let finds = |settings: &Settings| {
            (settings.recency, settings.days, settings.all_files, settings.external_drives, settings.exclude.clone())
        };
        if finds(&self.session.settings) != finds(&self.listed_with) {
            self.session.set_items(Vec::new());
            self.reload(cx);
        }
        cx.notify();
    }

    /// Keys while the settings are open. They are otherwise left to the settings.
    fn settings_key(&mut self, key: &Keystroke, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let Some((panel, _)) = &self.panel else { return false };
        if panel.read(cx).is_recording() {
            panel.clone().update(cx, |panel, cx| panel.record(key, cx));
            return true;
        }
        let unfocused_escape = key.key == "escape" && window.focused(cx).is_none();
        let close = is_settings_shortcut(key) || unfocused_escape;
        if close {
            self.close_settings(window, cx);
        }
        close
    }

    // ---- Keys ----

    /// Returns whether the key was used here, rather than left to the search field.
    fn key(&mut self, key: &Keystroke, window: &mut Window, cx: &mut Context<Self>) -> bool {
        if self.panel.is_some() {
            return self.settings_key(key, window, cx);
        }
        if self.session.is_running() {
            return self.press(key, window, cx);
        }
        // Pressing and releasing a modifier on its own arrives as a key of that name.
        let shift_clicked = std::mem::take(&mut self.shift_clicked);
        match key.key.as_str() {
            "shift" if self.session.zone == Zone::Search || shift_clicked || !self.is_bound("shift") => return false,
            tapped @ ("control" | "alt" | "platform" | "function")
                if self.session.zone == Zone::Search || !self.is_bound(tapped) =>
            {
                return false;
            }
            _ => {}
        }
        self.session.touched = true;
        cx.notify();
        let mods = key.modifiers;
        if is_settings_shortcut(key) {
            self.open_settings(window, cx);
            return true;
        }
        // With text in the search field, ⌘Z belongs to the text.
        if mods.platform && !mods.shift && key.key == "z" && self.query.read(cx).value().is_empty() {
            let action = self.session.undo();
            return self.act(action, window, cx);
        }
        if mods.platform || mods.control || mods.alt {
            return false;
        }
        self.press(key, window, cx)
    }

    fn press(&mut self, key: &Keystroke, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let zone = self.session.zone;
        let action = self.session.press(&key.key, key.modifiers.shift, key.key_char.as_deref());
        if self.session.zone != zone {
            self.focus_zone(window, cx);
        } else if zone == Zone::List && matches!(key.key.as_str(), "up" | "down") {
            self.show_highlighted(cx);
        }
        cx.notify();
        self.act(action, window, cx)
    }

    /// Returns whether the key was used, rather than left to the search field.
    fn act(&mut self, action: Action, window: &mut Window, cx: &mut Context<Self>) -> bool {
        match action {
            Action::Draw => {}
            Action::Text => return false,
            Action::SetQuery(text) => self.set_query(text, window, cx),
            Action::Finish(outcome) => (self.on_done.clone())(outcome, cx),
            Action::Bring(job) => {
                self.progress_task = Some(cx.spawn(async move |this, cx| {
                    while this.update(cx, |_, cx| cx.notify()).is_ok() {
                        cx.background_executor().timer(Duration::from_millis(100)).await;
                    }
                }));
                let work = cx.background_executor().spawn(async move { job.run() });
                cx.spawn(async move |this, cx| {
                    let finished = work.await;
                    let _ = this.update(cx, |this, cx| {
                        this.progress_task = None;
                        match this.session.brought(&finished) {
                            Some(outcome) => (this.on_done.clone())(outcome, cx),
                            None => this.reload(cx),
                        }
                        cx.notify();
                    });
                })
                .detach();
            }
            Action::CheckUndo(operator) => {
                let work = cx.background_executor().spawn(async move { check_undo(&operator) });
                cx.spawn(async move |this, cx| {
                    let check = work.await;
                    let _ = this.update(cx, |this, cx| {
                        this.session.show_undo(&check, "⌘Z");
                        cx.notify();
                    });
                })
                .detach();
            }
            Action::Undo(job) => {
                let work = cx.background_executor().spawn(async move { job.run() });
                cx.spawn(async move |this, cx| {
                    let report = work.await;
                    let _ = this.update(cx, |this, cx| {
                        this.session.undone(report);
                        this.reload(cx);
                        cx.notify();
                    });
                })
                .detach();
            }
        }
        true
    }

    fn is_bound(&self, key: &str) -> bool {
        let keys = &self.session.settings.keybindings;
        keys.choose == key_name(key) || keys.toggle_verb == key_name(key)
    }

    fn focus_search(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.session.zone = Zone::Search;
        self.query.focus_handle(cx).focus(window, cx);
    }

    /// Gives the keyboard to where the session says that keys go.
    fn focus_zone(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        match self.session.zone {
            Zone::Search => self.focus_search(window, cx),
            Zone::List | Zone::Tray => self.list_focus.focus(window, cx),
        }
    }

    fn set_query(&mut self, text: String, window: &mut Window, cx: &mut Context<Self>) {
        self.session.search(&text);
        self.query.update(cx, |query, cx| {
            let end = text.len();
            query.set_value(text, window, cx);
            query.set_selected_range(end..end, cx);
        });
        self.show_highlighted(cx);
    }

    /// Shows a message until the next key.
    pub fn say(&mut self, message: String) {
        self.session.message = Some(message);
    }

    // ---- Split ----

    /// The width shared by the list, the divider and the tray: all but the padding.
    fn split_width(window: &Window) -> Pixels {
        window.viewport_size().width - window.rem_size() * 1.5
    }

    fn tray_width(&self, window: &Window) -> Pixels {
        let width = Self::split_width(window);
        (width * self.tray_share.get()).min(width - GUTTER - MIN_COLUMN).max(MIN_COLUMN)
    }

    fn drag_divider(&mut self, event: &DragMoveEvent<DividerDrag>, _: &mut Window, cx: &mut Context<Self>) {
        let columns = event.bounds;
        let tray = columns.right() - event.event.position.x - GUTTER / 2.;
        let tray = tray.min(columns.size.width - GUTTER - MIN_COLUMN).max(MIN_COLUMN);
        self.tray_share.set(tray / columns.size.width);
        cx.notify();
    }

    /// Makes the tray just wide enough for its longest name, like a Finder column.
    fn fit_tray(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let share = if self.session.tray.is_empty() {
            DEFAULT_TRAY_SHARE
        } else {
            let rem = window.rem_size();
            let mut style = window.text_style();
            style.font_family = cx.theme().font_family.clone();
            let measure = |text: &str, size: Pixels| {
                let text: SharedString = text.replace('\n', " ").into();
                let run = style.to_run(text.len());
                window.text_system().shape_line(text, size, &[run], None).width()
            };
            let (small, tiny) = (rem * 0.875, rem * 0.75);
            let longest = (0..self.session.tray.len())
                .map(|position| {
                    let name = measure(&self.session.tray[position].item.name, small);
                    self.session.note(position).map_or(name, |note| name.max(measure(&note, tiny)))
                })
                .fold(px(0.), Pixels::max);
            // The rest of a tray row: paddings, gaps and borders, then the verb and the cross.
            let rest = rem * 3. + px(6.) + measure("Move", tiny).max(measure("Copy", tiny)) + measure("×", rem);
            (longest + rest) / Self::split_width(window)
        };
        self.tray_share.set(share.min(1.));
        cx.notify();
    }

    // ---- Drawing ----

    fn rows(&mut self, range: Range<usize>, _: &mut Window, cx: &mut Context<Self>) -> Vec<Stateful<Div>> {
        range.filter(|row| *row < self.session.visible.len()).map(|row| self.row(row, cx)).collect()
    }

    fn row(&self, row: usize, cx: &mut Context<Self>) -> Stateful<Div> {
        let theme = cx.theme();
        let item = &self.session.items[self.session.visible[row]];
        let verb = self.session.verb_of(&item.path);
        let highlighted = row == self.session.highlighted && self.session.zone != Zone::Tray;
        let mut details = place(item.path.parent().unwrap_or(Path::new("/")));
        if !item.is_dir {
            details = format!("{}  ·  {details}", size_label(item.size));
        }
        div()
            .id(("row", row))
            .w_full()
            .h(rems(2.5))
            .px_2()
            .flex()
            .items_center()
            .gap_2()
            .rounded_md()
            .when(highlighted, |this| this.bg(theme.accent))
            .when(highlighted && self.session.zone == Zone::List, |this| this.border_1().border_color(theme.primary))
            .child(icon(item, theme.muted_foreground))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .child(div().text_sm().truncate().child(SharedString::from(item.name.clone())))
                    .child(div().text_xs().truncate().text_color(theme.muted_foreground).child(details)),
            )
            .children(verb.map(|verb| verb_label(verb, theme.primary, theme.info)))
            .child(
                div()
                    .w(rems(3.8))
                    .flex_none()
                    .text_xs()
                    .text_right()
                    .text_color(theme.muted_foreground)
                    .child(age_label(self.session.clock.now - item.date)),
            )
            .on_click(cx.listener(move |this, _, window, cx| {
                if this.session.is_running() {
                    return;
                }
                this.session.touched = true;
                this.session.highlighted = row;
                this.session.go_to(Zone::List);
                this.focus_zone(window, cx);
                this.session.toggle_item(row);
                cx.notify();
            }))
    }

    fn tray_row(&self, position: usize, cx: &mut Context<Self>) -> Stateful<Div> {
        let theme = cx.theme();
        let entry = &self.session.tray[position];
        let note = self.session.note(position);
        div()
            .id(("tray", position))
            .px_2()
            .py_1()
            .flex()
            .items_center()
            .gap_2()
            .rounded_md()
            .border_1()
            .border_color(match () {
                _ if self.session.zone == Zone::Tray && position == self.session.tray_highlighted => theme.primary,
                _ if note.is_some() => theme.warning,
                _ => theme.border,
            })
            .child(
                div()
                    .id("verb")
                    .cursor_pointer()
                    .child(verb_label(entry.verb, theme.primary, theme.info))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.session.switch_verb(position);
                        cx.notify();
                    })),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .child(div().text_sm().truncate().child(SharedString::from(entry.item.name.clone())))
                    .children(note.map(|note| div().text_xs().truncate().text_color(theme.warning).child(note))),
            )
            .child(
                div()
                    .id("remove")
                    .cursor_pointer()
                    .px_1()
                    .text_color(theme.muted_foreground)
                    .child("×")
                    .on_click(cx.listener(move |this, _, window, cx| {
                        let zone = this.session.zone;
                        this.session.remove(position);
                        if this.session.zone != zone {
                            this.focus_zone(window, cx);
                        }
                        cx.notify();
                    })),
            )
    }

    fn hints(&self) -> String {
        let choose = key_label(&self.session.settings.keybindings.choose);
        let switch = key_label(&self.session.settings.keybindings.toggle_verb);
        match self.session.zone {
            Zone::Search => "Tab complete   ↓ list   Enter bring   Esc close   ⌘Z undo   ⌘, settings".into(),
            Zone::List => {
                format!("{choose} choose   {switch} Copy/Move   ⇧↓ choose several   → tray   Enter bring   Esc close")
            }
            Zone::Tray => format!("{switch} Copy/Move   {choose} remove   ← list   Enter bring   Esc close"),
        }
    }
}

impl Render for Overlay {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        window.set_rem_size(cx.theme().font_size);
        let frame = div()
            .size_full()
            .flex()
            .flex_col()
            .gap_2()
            .p_3()
            .font_family(cx.theme().font_family.clone())
            .bg(cx.theme().background)
            .text_color(cx.theme().foreground);
        if let Some((panel, _)) = &self.panel {
            return frame.child(panel.clone());
        }
        let tray: Vec<_> = (0..self.session.tray.len()).map(|position| self.tray_row(position, cx)).collect();
        let tray_width = self.tray_width(window);
        let theme = cx.theme();
        let destination_color = if self.session.needs_confirmation() { theme.warning } else { theme.foreground };
        let empty = self.session.empty_text();
        frame
            .capture_any_mouse_down(cx.listener(|this, event: &MouseDownEvent, _, _| {
                this.shift_clicked = event.modifiers.shift;
            }))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(div().flex_none().text_sm().text_color(theme.muted_foreground).child("Bring to"))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(destination_color)
                            .child(tilde(&self.session.destination)),
                    )
                    .when(!self.session.runner.for_real, |row| {
                        row.child(div().flex_none().text_xs().text_color(theme.warning).child("DRY RUN"))
                    }),
            )
            .child(Input::new(&self.query).id("search"))
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .flex()
                    .track_focus(&self.list_focus)
                    .on_drag_move(cx.listener(Self::drag_divider))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .h_full()
                            .children(empty.map(|text| {
                                div().p_4().text_sm().text_color(theme.muted_foreground).child(text)
                            }))
                            .child(
                                uniform_list("list", self.session.visible.len(), cx.processor(Self::rows))
                                    .size_full()
                                    .track_scroll(&self.scroll),
                            ),
                    )
                    .child(
                        div().flex_none().w(GUTTER).h_full().child(
                            div().relative().ml(GUTTER / 2.).w(px(1.)).h_full().child(
                                resize_handle::<DividerDrag, Empty>("divider", Axis::Horizontal)
                                    .on_drag(DividerDrag, |_, _, _, cx| cx.new(|_| Empty))
                                    .on_double_click(cx.listener(|this, _, window, cx| this.fit_tray(window, cx))),
                            ),
                        ),
                    )
                    .child(
                        div()
                            .w(tray_width)
                            .flex_none()
                            .h_full()
                            .flex()
                            .flex_col()
                            .gap_2()
                            .child(
                                div().text_sm().text_color(theme.muted_foreground).child(self.session.tray_title()),
                            )
                            .child(
                                div()
                                    .id("tray-items")
                                    .flex_1()
                                    .min_h_0()
                                    .overflow_y_scroll()
                                    .flex()
                                    .flex_col()
                                    .gap_1()
                                    .when(tray.is_empty(), |this| {
                                        this.text_xs()
                                            .text_color(theme.muted_foreground)
                                            .child(self.session.empty_tray_text())
                                    })
                                    .children(tray),
                            ),
                    ),
            )
            .children(self.store.read(cx).problem.as_ref().map(|problem| {
                div()
                    .text_xs()
                    .truncate()
                    .text_color(theme.warning)
                    .child(format!("Settings ignored, using the defaults (⌘, to fix): {}", problem.replace('\n', " ")))
            }))
            .children(Some(self.session.message_lines()).filter(|lines| !lines.is_empty()).map(|lines| {
                div()
                    .text_xs()
                    .text_color(theme.warning)
                    .children(lines.into_iter().map(|line| div().truncate().child(line)))
            }))
            .children(self.session.refused_text().map(|text| {
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .text_xs()
                    .text_color(theme.warning)
                    .child(div().min_w_0().truncate().child(text))
                    .child(
                        Button::new("privacy-settings")
                            .xsmall()
                            .label("Open Privacy Settings")
                            .on_click(|_, _, cx| cx.open_url(PRIVACY_SETTINGS)),
                    )
            }))
            .child(match (self.session.progress(), self.session.confirmation()) {
                (Some(text), _) => div().text_xs().truncate().child(text),
                (None, Some(text)) => div().text_xs().truncate().text_color(theme.warning).child(text),
                _ => div().text_xs().truncate().text_color(theme.muted_foreground).child(self.hints()),
            })
    }
}

fn is_settings_shortcut(key: &Keystroke) -> bool {
    key.key == "," && key.modifiers.platform
}

fn icon(item: &Item, color: Hsla) -> impl IntoElement {
    let folder = item.is_dir && !item.is_bundle();
    svg().path(if folder { "icons/folder.svg" } else { "icons/file.svg" }).size_4().flex_none().text_color(color)
}

fn verb_label(verb: Verb, copy: Hsla, moving: Hsla) -> Div {
    let color = if verb == Verb::Copy { copy } else { moving };
    div().flex_none().px_1().rounded_sm().border_1().border_color(color).text_xs().text_color(color).child(verb.label())
}

#[cfg(test)]
#[path = "ui_tests.rs"]
mod tests;
