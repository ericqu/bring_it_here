//! The settings screen: categories on the left, searchable, saved as you change them.

use crate::about;
use crate::front::permission_holder;
use crate::settings::{FONT_SIZES, MAX_DAYS, PRIVACY_SETTINGS, Settings, Store, key_label, key_name};
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::setting::{
    NumberFieldOptions, SettingField, SettingGroup, SettingItem, SettingPage, Settings as SettingsView, SettingsState,
};
use gpui_kit::component::{ActiveTheme, Sizable};
use gpui_kit::prelude::*;
use gpui_kit::{
    App, Axis, Context, Entity, EventEmitter, Focusable, FontWeight, KeyDownEvent, Keystroke, SharedString,
    Subscription, Window, div, font, px,
};
use serde::Serialize;
use serde::de::DeserializeOwned;

pub enum PanelEvent {
    Close,
    EditFile,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum KeySlot {
    Choose,
    ToggleVerb,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum ListSetting {
    Confirm,
    Exclude,
}

impl ListSetting {
    fn of(self, settings: &mut Settings) -> &mut Vec<String> {
        match self {
            Self::Confirm => &mut settings.confirm_destinations,
            Self::Exclude => &mut settings.exclude,
        }
    }

    fn read(self, settings: &Settings) -> Vec<String> {
        self.of(&mut settings.clone()).clone()
    }
}

pub struct SettingsPanel {
    store: Entity<Store>,
    view: Entity<SettingsState>,
    fonts: Vec<(SharedString, SharedString)>,
    /// The binding that takes the next key pressed.
    recording: Option<KeySlot>,
    new_confirm: Entity<InputState>,
    new_exclude: Entity<InputState>,
    _subscriptions: Vec<Subscription>,
}

impl EventEmitter<PanelEvent> for SettingsPanel {}

impl SettingsPanel {
    pub fn new(store: Entity<Store>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let view = cx.new(|cx| SettingsState::new(window, cx));
        view.focus_handle(cx).focus(window, cx);
        let input = |hint: &'static str, window: &mut Window, cx: &mut Context<Self>| {
            cx.new(|cx| InputState::new(window, cx).placeholder(hint))
        };
        let new_confirm = input("Add a folder, such as ~/Desktop", window, cx);
        let new_exclude = input("Add a path or a folder name", window, cx);
        let mut subscriptions = vec![cx.observe(&store, |_, _, cx| cx.notify())];
        for (list, input) in [(ListSetting::Confirm, &new_confirm), (ListSetting::Exclude, &new_exclude)] {
            subscriptions.push(cx.subscribe_in(input, window, move |this, _, event: &InputEvent, window, cx| {
                if matches!(event, InputEvent::PressEnter { .. }) {
                    this.add_to_list(list, window, cx);
                }
            }));
        }
        Self {
            fonts: fonts(&store.read(cx).settings, cx),
            store,
            view,
            recording: None,
            new_confirm,
            new_exclude,
            _subscriptions: subscriptions,
        }
    }

    #[cfg(test)]
    pub fn start_recording_choose(&mut self) {
        self.recording = Some(KeySlot::Choose);
    }

    pub fn is_recording(&self) -> bool {
        self.recording.is_some()
    }

    /// Takes a key for the binding being changed. `Esc` gives up.
    pub fn record(&mut self, key: &Keystroke, cx: &mut Context<Self>) {
        let mods = key.modifiers;
        if mods.platform || mods.control || mods.alt {
            return;
        }
        let Some(slot) = self.recording.take() else { return };
        cx.notify();
        if key.key == "escape" {
            return;
        }
        let name = key_name(&key.key);
        self.store.update(cx, |store, cx| {
            store.edit(
                |settings| match slot {
                    KeySlot::Choose => settings.keybindings.choose = name,
                    KeySlot::ToggleVerb => settings.keybindings.toggle_verb = name,
                },
                cx,
            )
        });
    }

    fn list_input(&self, list: ListSetting) -> &Entity<InputState> {
        match list {
            ListSetting::Confirm => &self.new_confirm,
            ListSetting::Exclude => &self.new_exclude,
        }
    }

    fn add_to_list(&mut self, list: ListSetting, window: &mut Window, cx: &mut Context<Self>) {
        let input = self.list_input(list).clone();
        let text = input.read(cx).value().trim().to_string();
        if text.is_empty() {
            return;
        }
        input.update(cx, |input, cx| input.set_value("", window, cx));
        self.store.update(cx, |store, cx| {
            store.edit(
                |settings| {
                    let entries = list.of(settings);
                    if !entries.contains(&text) {
                        entries.push(text);
                    }
                },
                cx,
            )
        });
    }

    // ---- Fields ----

    /// A choice between the names of an enum, or any other text value.
    fn choice<T: Serialize + DeserializeOwned + 'static>(
        &self,
        options: Vec<(SharedString, SharedString)>,
        get: fn(&Settings) -> &T,
        set: fn(&mut Settings, T),
    ) -> SettingField<SharedString> {
        let (read, write) = (self.store.clone(), self.store.clone());
        SettingField::dropdown(
            options,
            move |cx| name_of(get(&read.read(cx).settings)),
            move |name, cx| {
                if let Ok(value) = serde_json::from_value(name.as_str().into()) {
                    write.update(cx, |store, cx| store.edit(|settings| set(settings, value), cx));
                }
            },
        )
        .default_value(name_of(get(&Settings::default())))
    }

    fn number(
        &self,
        (min, max): (f64, f64),
        get: fn(&Settings) -> f64,
        set: fn(&mut Settings, f64),
    ) -> SettingField<f64> {
        let (read, write) = (self.store.clone(), self.store.clone());
        SettingField::number_input(
            NumberFieldOptions { min, max, step: 1. },
            move |cx| get(&read.read(cx).settings),
            move |value, cx| write.update(cx, |store, cx| store.edit(|settings| set(settings, value), cx)),
        )
        .default_value(get(&Settings::default()))
    }

    fn list(&self, list: ListSetting, cx: &mut Context<Self>) -> SettingField<SharedString> {
        let (panel, store, input) = (cx.entity(), self.store.clone(), self.list_input(list).clone());
        let (dirty, reset) = (self.store.clone(), self.store.clone());
        let id = if list == ListSetting::Confirm { "confirm" } else { "exclude" };
        SettingField::render(move |_, _, cx| {
            let theme = cx.theme();
            let (border, muted) = (theme.border, theme.muted_foreground);
            let entries = list.read(&store.read(cx).settings);
            let rows = entries.into_iter().enumerate().map(|(ix, entry)| {
                let store = store.clone();
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .px_2()
                    .py_0p5()
                    .rounded_sm()
                    .border_1()
                    .border_color(border)
                    .text_sm()
                    .child(entry.clone())
                    .child(
                        div()
                            .id((id, ix))
                            .px_1()
                            .cursor_pointer()
                            .text_color(muted)
                            .child("×")
                            .on_click(move |_, _, cx| {
                                store.update(cx, |store, cx| {
                                    store.edit(|settings| list.of(settings).retain(|other| *other != entry), cx)
                                })
                            }),
                    )
            });
            let panel = panel.clone();
            div().w_full().flex().flex_col().gap_1().children(rows).child(
                div()
                    .flex()
                    .gap_1()
                    .child(div().flex_1().min_w_0().child(Input::new(&input).small()))
                    .child(Button::new((id, 1000usize)).small().label("Add").on_click(move |_, window, cx| {
                        panel.update(cx, |panel, cx| panel.add_to_list(list, window, cx));
                    })),
            )
        })
        .on_reset(
            move |cx| list.read(&dirty.read(cx).settings) != list.read(&Settings::default()),
            move |_, cx| {
                reset.update(cx, |store, cx| {
                    store.edit(|settings| *list.of(settings) = list.read(&Settings::default()), cx)
                })
            },
        )
    }

    fn key(&self, slot: KeySlot, cx: &mut Context<Self>) -> SettingField<SharedString> {
        let get = move |settings: &Settings| match slot {
            KeySlot::Choose => settings.keybindings.choose.clone(),
            KeySlot::ToggleVerb => settings.keybindings.toggle_verb.clone(),
        };
        let (panel, store) = (cx.entity(), self.store.clone());
        let (dirty, reset) = (self.store.clone(), self.store.clone());
        SettingField::render(move |_, _, cx| {
            let recording = panel.read(cx).recording == Some(slot);
            let label = match recording {
                true => "Press a key, or Esc".into(),
                false => key_label(&get(&store.read(cx).settings)),
            };
            let panel = panel.clone();
            Button::new(if slot == KeySlot::Choose { "record-choose" } else { "record-toggle" })
                .small()
                .when(recording, |this| this.primary())
                .label(label)
                .on_click(move |_, _, cx| {
                    panel.update(cx, |panel, cx| {
                        panel.recording = Some(slot);
                        cx.notify();
                    })
                })
        })
        .on_reset(
            move |cx| get(&dirty.read(cx).settings) != get(&Settings::default()),
            move |_, cx| {
                reset.update(cx, |store, cx| {
                    store.edit(
                        |settings| match slot {
                            KeySlot::Choose => settings.keybindings.choose = get(&Settings::default()),
                            KeySlot::ToggleVerb => settings.keybindings.toggle_verb = get(&Settings::default()),
                        },
                        cx,
                    )
                })
            },
        )
    }

    fn pages(&self, cx: &mut Context<Self>) -> Vec<SettingPage> {
        let all_files = (self.store.clone(), self.store.clone());
        let drives = (self.store.clone(), self.store.clone());
        let browser = (self.store.clone(), self.store.clone());
        let terminal = (self.store.clone(), self.store.clone());
        let page = |title: &'static str, items: Vec<SettingItem>| {
            SettingPage::new(title).group(SettingGroup::new().items(items))
        };
        vec![
            page(
                "General",
                vec![
                    item(
                        "Default Verb",
                        "defaultVerb",
                        "What happens to an item when you choose it.",
                        self.choice(
                            options(&[("copy", "Copy"), ("move", "Move")]),
                            |settings| &settings.default_verb,
                            |settings, value| settings.default_verb = value,
                        ),
                    ),
                    item(
                        "On Collision",
                        "onCollision",
                        "What to do when the destination already has an item with that name.",
                        self.choice(
                            options(&[("rename", "Rename (add a number)"), ("skip", "Skip")]),
                            |settings| &settings.on_collision,
                            |settings, value| settings.on_collision = value,
                        ),
                    ),
                    item(
                        "Confirm Destinations",
                        "confirmDestinations desktop",
                        "Bringing items to these folders takes a second Enter.",
                        self.list(ListSetting::Confirm, cx),
                    )
                    .layout(Axis::Vertical),
                    item(
                        "Browser Folder",
                        "browserFolder downloads chrome safari hotkey",
                        "Where to bring items when the hotkey is pressed in a web browser.",
                        SettingField::input(
                            move |cx| browser.0.read(cx).settings.browser_folder.clone().into(),
                            move |folder: SharedString, cx| {
                                browser.1.update(cx, |store, cx| {
                                    store.edit(|settings| settings.browser_folder = folder.to_string(), cx)
                                })
                            },
                        )
                        .default_value(Settings::default().browser_folder),
                    ),
                    item(
                        "Terminal Interface",
                        "terminalInterface tui console",
                        "Stay in the terminal when launched from one, instead of opening this window.",
                        SettingField::switch(
                            move |cx| terminal.0.read(cx).settings.terminal_interface,
                            move |on, cx| {
                                terminal.1.update(cx, |store, cx| {
                                    store.edit(|settings| settings.terminal_interface = on, cx)
                                })
                            },
                        )
                        .default_value(Settings::default().terminal_interface),
                    ),
                ],
            ),
            page(
                "Search",
                vec![
                    item(
                        "Recency",
                        "recency order sort",
                        "The date that decides which items come first.",
                        self.choice(
                            options(&[
                                ("dateAdded", "Date added"),
                                ("dateModified", "Date modified"),
                                ("dateCreated", "Date created"),
                            ]),
                            |settings| &settings.recency,
                            |settings, value| settings.recency = value,
                        ),
                    ),
                    item(
                        "Days",
                        "search.days period",
                        "How many days back to look.",
                        self.number(
                            (1., MAX_DAYS.into()),
                            |settings| settings.days.into(),
                            |settings, value| settings.days = value as u32,
                        ),
                    ),
                    item(
                        "All Files",
                        "search.allFiles age old everything",
                        "List every file, whatever its age, and ignore Days. The newest still appear first, but the complete list takes about three times as long.",
                        SettingField::switch(
                            move |cx| all_files.0.read(cx).settings.all_files,
                            move |on, cx| {
                                all_files.1.update(cx, |store, cx| store.edit(|settings| settings.all_files = on, cx))
                            },
                        )
                        .default_value(Settings::default().all_files),
                    ),
                    item(
                        "External Drives",
                        "search.externalDrives volumes usb",
                        "Also look on connected drives.",
                        SettingField::switch(
                            move |cx| drives.0.read(cx).settings.external_drives,
                            move |on, cx| {
                                drives.1.update(cx, |store, cx| store.edit(|settings| settings.external_drives = on, cx))
                            },
                        )
                        .default_value(Settings::default().external_drives),
                    ),
                    item(
                        "Protected Folders",
                        "permission privacy downloads desktop documents cloud drives icloud onedrive google dropbox access",
                        format!(
                            "bring needs permission from macOS to list and copy your files in Downloads, Desktop, Documents and cloud drives. The permission belongs to the app that starts bring, or to bring itself when a shortcut starts it{}. To give or remove it, find that name under Files & Folders, then reopen the app. To do without one of these places, add it to Exclude.",
                            permission_holder().map(|app| format!(" (now {app})")).unwrap_or_default(),
                        ),
                        SettingField::render(|_, _, _| {
                            Button::new("privacy-settings")
                                .small()
                                .label("Open Privacy Settings")
                                .on_click(|_, _, cx| cx.open_url(PRIVACY_SETTINGS))
                        }),
                    ),
                    item(
                        "Exclude",
                        "search.exclude ignore hidden",
                        "Folders to leave out: a path, or a name to leave out everywhere. ~/Library keeps cloud drives. Hidden files are always left out.",
                        self.list(ListSetting::Exclude, cx),
                    )
                    .layout(Axis::Vertical),
                ],
            ),
            page(
                "Appearance",
                vec![
                    item(
                        "Font Family",
                        "fontFamily",
                        "The font of the whole window.",
                        self.choice(
                            self.fonts.clone(),
                            |settings| &settings.font_family,
                            |settings, value| settings.font_family = value,
                        ),
                    ),
                    item(
                        "Font Size",
                        "fontSize text",
                        "The size of file names. The rest of the text and the rows follow.",
                        self.number(
                            (*FONT_SIZES.start(), *FONT_SIZES.end()),
                            |settings| settings.font_size,
                            |settings, value| settings.font_size = value,
                        ),
                    ),
                ],
            ),
            page(
                "Keyboard",
                vec![
                    item(
                        "Choose",
                        "keybindings.choose select shortcut",
                        "Add an item to “Bringing here”, or take it back out. Click, then press a key or tap a modifier.",
                        self.key(KeySlot::Choose, cx),
                    ),
                    item(
                        "Toggle Verb",
                        "keybindings.toggleVerb copy move shortcut",
                        "Switch an item between Copy and Move.",
                        self.key(KeySlot::ToggleVerb, cx),
                    ),
                ],
            ),
            page("About", vec![SettingItem::render(|_, _, cx| about_page(cx)).keywords(["about version licenses credits help"])])
                .resettable(false),
        ]
    }
}

fn about_page(cx: &App) -> impl IntoElement + use<> {
    let muted = cx.theme().muted_foreground;
    let link = |id: &'static str, label: &'static str, url: &'static str| {
        Button::new(id).small().label(label).on_click(move |_, _, cx| cx.open_url(url))
    };
    let credits = about::CREDITS.iter().map(|(name, role, url)| {
        div()
            .flex()
            .items_center()
            .gap_2()
            .child(Button::new(*name).small().link().label(*name).on_click(|_, _, cx| cx.open_url(url)))
            .child(div().text_color(muted).child(*role))
    });
    div()
        .w_full()
        .flex()
        .flex_col()
        .gap_3()
        .text_sm()
        .child(
            div()
                .child(div().font_weight(FontWeight::SEMIBOLD).child(format!("bring_it_here {}", about::VERSION)))
                .child(div().text_color(muted).child(format!("{}. MIT License.", about::COPYRIGHT))),
        )
        .child(
            div()
                .flex()
                .gap_2()
                .child(link("about-help", "Help", about::HELP))
                .child(link("about-source", "Source code", about::REPOSITORY)),
        )
        .child(div().child("Built with").children(credits).child(
            div().text_color(muted).child("and many smaller libraries. Their licenses are in one list."),
        ))
        .child(div().flex().child(Button::new("about-licenses").small().label("Show licenses").on_click(|_, _, cx| {
            let opened = cx.background_executor().spawn(async { about::open_licenses() });
            cx.spawn(async move |cx| {
                if opened.await.is_err() {
                    cx.update(|cx| cx.open_url(concat!(env!("CARGO_PKG_REPOSITORY"), "/blob/main/THIRD_PARTY_LICENSES")));
                }
            })
            .detach();
        })))
}

impl Render for SettingsPanel {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let pages = self.pages(cx);
        let theme = cx.theme();
        div()
            .size_full()
            .flex()
            .flex_col()
            .gap_2()
            // Open menus and a search in progress use Esc first.
            .on_key_down(cx.listener(|_, event: &KeyDownEvent, _, cx| {
                if event.keystroke.key == "escape" {
                    cx.stop_propagation();
                    cx.emit(PanelEvent::Close);
                }
            }))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(div().flex_1().font_weight(FontWeight::SEMIBOLD).child("Settings"))
                    .child(
                        Button::new("edit-file")
                            .small()
                            .ghost()
                            .label("Edit settings.jsonc")
                            .on_click(cx.listener(|_, _, _, cx| cx.emit(PanelEvent::EditFile))),
                    )
                    .child(
                        Button::new("close-settings")
                            .small()
                            .label("Done")
                            .on_click(cx.listener(|_, _, _, cx| cx.emit(PanelEvent::Close))),
                    ),
            )
            .children(self.store.read(cx).problem.as_ref().map(|problem| {
                div()
                    .text_xs()
                    .text_color(theme.warning)
                    .child(format!("Not changed: {}", problem.replace('\n', " ")))
            }))
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .border_1()
                    .border_color(theme.border)
                    .rounded_md()
                    .overflow_hidden()
                    .child(SettingsView::new("settings").sidebar_width(px(170.)).state(&self.view).pages(pages)),
            )
    }
}

fn item(
    title: &'static str,
    keywords: &'static str,
    description: impl Into<SharedString>,
    field: impl gpui_kit::component::setting::AnySettingField + 'static,
) -> SettingItem {
    SettingItem::new(title, field).description(description.into()).keywords([keywords])
}

fn options(names: &[(&'static str, &'static str)]) -> Vec<(SharedString, SharedString)> {
    names.iter().map(|(name, label)| ((*name).into(), (*label).into())).collect()
}

fn name_of<T: Serialize>(value: &T) -> SharedString {
    match serde_json::to_value(value) {
        Ok(serde_json::Value::String(name)) => name.into(),
        _ => SharedString::default(),
    }
}

/// The installed fonts that suit a dense list, plus the one in use.
fn fonts(settings: &Settings, cx: &App) -> Vec<(SharedString, SharedString)> {
    const SUGGESTED: [&str; 6] =
        ["SF Compact", "SF Compact Text", "SF Compact Rounded", "Avenir Next", "Helvetica Neue", "Inter"];
    let mut names: Vec<_> = SUGGESTED.into_iter().filter(|name| is_installed(name, cx)).collect();
    let current = settings.font_family.as_str();
    if current != "system" && !names.contains(&current) {
        names.push(current);
    }
    let mut fonts = options(&[("system", "SF Pro (system)")]);
    fonts.extend(names.into_iter().map(|name| (name.to_string().into(), name.to_string().into())));
    fonts
}

fn is_installed(name: &str, cx: &App) -> bool {
    // A missing font resolves to the same substitute as one that cannot exist.
    let resolve = |name: &str| cx.text_system().resolve_font(&font(name.to_string()));
    resolve(name) != resolve("bring: no such font")
}

/// The font to draw with: the user's, or the system's if it is missing.
pub fn font_family(settings: &Settings, cx: &App) -> SharedString {
    match settings.font_family.as_str() {
        name if name != "system" && is_installed(name, cx) => name.to_string().into(),
        _ => ".SystemUIFont".into(),
    }
}
