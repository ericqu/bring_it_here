//! User settings: a commented JSON file, edited by hand or from the settings screen.

use crate::plan::Verb;
use crate::recent::{home, replace_file};
use gpui_kit::Context;
use jsonc_parser::ParseOptions;
use jsonc_parser::cst::{CstInputValue, CstObject, CstRootNode};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::{fs, io};

const DEFAULT_TEXT: &str = include_str!("settings.default.jsonc");
const SCHEMA: &str = include_str!("settings.schema.json");
pub const MAX_DAYS: u32 = 3650;
/// Opens System Settings where access to iCloud Drive and other places is given and removed.
pub const PRIVACY_SETTINGS: &str =
    "x-apple.systempreferences:com.apple.settings.PrivacySecurity.extension?Privacy_FilesAndFolders";
pub const FONT_SIZES: std::ops::RangeInclusive<f64> = 10.0..=20.0;
/// Keys with a fixed meaning in the overlay.
const RESERVED: [&str; 8] = ["enter", "escape", "tab", "up", "down", "left", "right", "backspace"];

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum Recency {
    DateAdded,
    DateModified,
    DateCreated,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum OnCollision {
    Rename,
    Skip,
}

#[derive(Clone, Debug, PartialEq, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields, rename_all = "camelCase")]
pub struct Settings {
    #[serde(rename = "$schema")]
    schema: String,
    pub default_verb: Verb,
    pub recency: Recency,
    pub on_collision: OnCollision,
    pub confirm_destinations: Vec<String>,
    /// Where to bring items when a browser is in front.
    pub browser_folder: String,
    /// Stay in the terminal when launched from one, rather than open the window.
    pub terminal_interface: bool,
    #[serde(rename = "search.days")]
    pub days: u32,
    /// List every file, whatever its age, instead of those of the last `days` days.
    #[serde(rename = "search.allFiles")]
    pub all_files: bool,
    #[serde(rename = "search.externalDrives")]
    pub external_drives: bool,
    #[serde(rename = "search.exclude")]
    pub exclude: Vec<String>,
    pub font_family: String,
    /// The size of file names. Everything else follows from it.
    pub font_size: f64,
    pub keybindings: Keys,
}

#[derive(Clone, Debug, PartialEq, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields, rename_all = "camelCase")]
pub struct Keys {
    pub choose: String,
    pub toggle_verb: String,
}

impl Default for Keys {
    fn default() -> Self {
        Self { choose: "space".into(), toggle_verb: "shift".into() }
    }
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            schema: "./settings.schema.json".into(),
            default_verb: Verb::Copy,
            recency: Recency::DateAdded,
            on_collision: OnCollision::Rename,
            confirm_destinations: vec!["~/Desktop".into()],
            browser_folder: "~/Downloads".into(),
            terminal_interface: false,
            days: 30,
            all_files: false,
            external_drives: true,
            exclude: ["~/Library", "node_modules", "target"].map(String::from).into(),
            font_family: "system".into(),
            font_size: 13.,
            keybindings: Keys::default(),
        }
    }
}

impl Settings {
    /// The user's settings, or the defaults and what is wrong with the file.
    fn load(file: &Path) -> (Self, Option<String>) {
        match fs::read_to_string(file) {
            Ok(text) => match Self::parse(&text) {
                Ok(settings) => (settings, None),
                Err(problem) => (Self::default(), Some(problem)),
            },
            Err(error) if error.kind() == io::ErrorKind::NotFound => (Self::default(), None),
            Err(error) => (Self::default(), Some(error.to_string())),
        }
    }

    pub fn parse(text: &str) -> Result<Self, String> {
        let settings: Self = jsonc_parser::parse_to_serde_value(text, &ParseOptions::default())
            .map_err(|error| error.to_string())?;
        settings.checked()
    }

    fn checked(mut self) -> Result<Self, String> {
        if !(1..=MAX_DAYS).contains(&self.days) {
            return Err(format!("search.days must be from 1 to {MAX_DAYS}"));
        }
        if !FONT_SIZES.contains(&self.font_size) {
            return Err(format!("fontSize must be from {} to {}", FONT_SIZES.start(), FONT_SIZES.end()));
        }
        let keys = &mut self.keybindings;
        keys.choose = checked_key(&keys.choose)?;
        keys.toggle_verb = checked_key(&keys.toggle_verb)?;
        if keys.choose == keys.toggle_verb {
            return Err(format!("\"{}\" cannot both choose items and switch Copy/Move", key_label(&keys.choose)));
        }
        Ok(self)
    }

    pub fn needs_confirmation(&self, destination: &Path) -> bool {
        self.confirm_destinations.iter().map(|path| expand(path)).any(|path| {
            // The destination has no symlinks in it, but the setting may.
            path == destination || path.canonicalize().is_ok_and(|path| path == destination)
        })
    }
}

/// The settings' name for a key, from the user's or gpui's. A modifier alone means tapping it.
pub fn key_name(key: &str) -> String {
    match key.to_lowercase().as_str() {
        "platform" | "command" => "cmd".into(),
        "alt" => "option".into(),
        "control" => "ctrl".into(),
        "function" => "fn".into(),
        " " => "space".into(),
        name => name.to_string(),
    }
}

fn checked_key(key: &str) -> Result<String, String> {
    let name = key_name(key);
    if RESERVED.contains(&name.as_str()) {
        return Err(format!("the key \"{key}\" is already used for something else"));
    }
    let named = ["space", "delete", "shift", "ctrl", "option", "cmd", "fn"].contains(&name.as_str());
    if named || name.chars().count() == 1 { Ok(name) } else { Err(format!("\"{key}\" is not a single key")) }
}

/// How a key is shown in the hints.
pub fn key_label(name: &str) -> String {
    match name {
        "space" => "Space",
        "delete" => "⌦",
        "shift" => "⇧",
        "ctrl" => "⌃",
        "option" => "⌥",
        "cmd" => "⌘",
        "fn" => "fn",
        other => return other.to_uppercase(),
    }
    .into()
}

/// Turns a leading `~` into the home folder.
pub fn expand(path: &str) -> PathBuf {
    match path.strip_prefix('~') {
        Some(rest) => home().join(rest.trim_start_matches('/')),
        None => path.into(),
    }
}

pub fn default_file() -> PathBuf {
    home().join(".config/bring_it_here/settings.jsonc")
}

/// Writes the commented defaults, unless the file is already there.
fn create(file: &Path) -> io::Result<()> {
    let folder = file.parent().unwrap_or(Path::new("/"));
    fs::create_dir_all(folder)?;
    // The schema is ours, so it always follows the installed version.
    fs::write(folder.join("settings.schema.json"), SCHEMA)?;
    match fs::File::create_new(file) {
        Ok(mut new) => io::Write::write_all(&mut new, DEFAULT_TEXT.as_bytes()),
        Err(error) if error.kind() == io::ErrorKind::AlreadyExists => Ok(()),
        Err(error) => Err(error),
    }
}

/// Opens the file in VS Code, or in the default text editor without it.
pub fn open_in_editor(file: &Path) -> io::Result<()> {
    create(file)?;
    let open = |how: &[&str]| Command::new("/usr/bin/open").args(how).arg(file).output();
    if open(&["-b", "com.microsoft.VSCode"])?.status.success() || open(&["-t"])?.status.success() {
        return Ok(());
    }
    Err(io::Error::other(format!("no editor could open {}", file.display())))
}

/// The settings in use, shared by the overlay and the settings screen.
pub struct Store {
    pub settings: Settings,
    /// Why the file, or the last change, was refused.
    pub problem: Option<String>,
    pub file: PathBuf,
}

impl Store {
    pub fn open(file: PathBuf) -> Self {
        let (settings, problem) = Settings::load(&file);
        Self { settings, problem, file }
    }

    /// Makes a change, and saves it without disturbing the rest of the file.
    pub fn edit(&mut self, change: impl FnOnce(&mut Settings), cx: &mut Context<Self>) {
        match self.try_edit(change) {
            Ok(settings) => {
                self.settings = settings;
                self.problem = None;
            }
            Err(problem) => self.problem = Some(problem),
        }
        cx.notify();
    }

    fn try_edit(&self, change: impl FnOnce(&mut Settings)) -> Result<Settings, String> {
        // Starting from the file keeps edits made to it since the launch. A file that
        // cannot be read is never written to, so nothing in it can be lost.
        let (before, problem) = Settings::load(&self.file);
        if let Some(problem) = problem {
            return Err(problem);
        }
        let mut after = before.clone();
        change(&mut after);
        let after = after.checked()?;
        if after == before {
            return Ok(after);
        }
        save(&self.file, &before, &after).map_err(|error| format!("could not save: {error}"))?;
        Ok(after)
    }
}

fn save(file: &Path, before: &Settings, after: &Settings) -> io::Result<()> {
    create(file)?;
    let text = rewrite(&fs::read_to_string(file)?, before, after).map_err(io::Error::other)?;
    // Follow a symlink, as dotfiles often are, rather than replace it.
    replace_file(&file.canonicalize()?, text.as_bytes())
}

/// The text with only the changed settings replaced. Comments and layout stay.
fn rewrite(text: &str, before: &Settings, after: &Settings) -> Result<String, String> {
    let root = CstRootNode::parse(text, &ParseOptions::default()).map_err(|error| error.to_string())?;
    let object = root.object_value_or_create().ok_or("the file does not contain an object")?;
    let value = |settings| serde_json::to_value(settings).map_err(|error| error.to_string());
    apply(&object, &value(before)?, &value(after)?);
    let text = root.to_string();
    match Settings::parse(&text) {
        Ok(saved) if saved == *after => Ok(text),
        _ => Err("the change could not be written safely".into()),
    }
}

fn apply(object: &CstObject, before: &Value, after: &Value) {
    for (name, value) in after.as_object().into_iter().flatten() {
        if before.get(name) == Some(value) {
            continue;
        }
        match (object.get(name), value.is_object(), object.object_value(name)) {
            (_, true, Some(inner)) => apply(&inner, &before[name], value),
            (Some(property), ..) => property.set_value(cst(value)),
            (None, ..) => drop(object.append(name, cst(value))),
        }
    }
}

fn cst(value: &Value) -> CstInputValue {
    match value {
        Value::Null => CstInputValue::Null,
        Value::Bool(value) => CstInputValue::Bool(*value),
        Value::Number(number) => CstInputValue::Number(match number.as_f64() {
            Some(whole) if whole.fract() == 0. => format!("{whole:.0}"),
            _ => number.to_string(),
        }),
        Value::String(text) => CstInputValue::String(text.clone()),
        Value::Array(items) => CstInputValue::Array(items.iter().map(cst).collect()),
        Value::Object(fields) => {
            CstInputValue::Object(fields.iter().map(|(name, value)| (name.clone(), cst(value))).collect())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeSet;

    #[test]
    fn the_default_file_matches_the_defaults_and_the_schema() {
        assert_eq!(Settings::parse(DEFAULT_TEXT).unwrap(), Settings::default());
        let schema: serde_json::Value = serde_json::from_str(SCHEMA).unwrap();
        let file: serde_json::Value = jsonc_parser::parse_to_serde_value(DEFAULT_TEXT, &ParseOptions::default()).unwrap();
        let keys = |value: &serde_json::Value| value.as_object().unwrap().keys().cloned().collect::<BTreeSet<_>>();
        assert_eq!(keys(&schema["properties"]), keys(&file));
        assert_eq!(keys(&schema["properties"]["keybindings"]["properties"]), keys(&file["keybindings"]));
        assert_eq!(schema["properties"]["search.days"]["maximum"], MAX_DAYS);
    }

    #[test]
    fn a_folder_to_confirm_may_be_a_symlink() {
        let root = tempfile::tempdir().unwrap();
        let real = root.path().canonicalize().unwrap();
        std::os::unix::fs::symlink(&real, real.join("link")).unwrap();
        let confirm_destinations = vec![real.join("link").display().to_string()];
        let settings = Settings { confirm_destinations, ..Settings::default() };
        assert!(settings.needs_confirmation(&real) && !settings.needs_confirmation(Path::new("/")));
    }

    #[test]
    fn a_partial_file_keeps_the_other_defaults() {
        let settings = Settings::parse("{ \"defaultVerb\": \"move\", /* mine */ }").unwrap();
        assert_eq!(settings, Settings { default_verb: Verb::Move, ..Settings::default() });
    }

    #[test]
    fn mistakes_are_reported() {
        for text in [
            "{ \"defaultVerb\": \"steal\" }",
            "{ \"defaultVreb\": \"copy\" }",
            "{ \"defaultVerb\": ",
            "{ \"search.days\": 0 }",
            "{ \"fontSize\": 90 }",
            "{ \"keybindings\": { \"toggleVerb\": \"enter\" } }",
            "{ \"keybindings\": { \"toggleVerb\": \"cmd+m\" } }",
            "{ \"keybindings\": { \"toggleVerb\": \"space\" } }",
        ] {
            assert!(Settings::parse(text).is_err(), "{text}");
        }
    }

    #[test]
    fn creating_never_replaces_the_users_file() {
        let folder = tempfile::tempdir().unwrap();
        let file = folder.path().join("new/settings.jsonc");
        create(&file).unwrap();
        assert_eq!(fs::read_to_string(&file).unwrap(), DEFAULT_TEXT);
        fs::write(&file, "{}").unwrap();
        create(&file).unwrap();
        assert_eq!(fs::read_to_string(&file).unwrap(), "{}");
    }

    #[test]
    fn saving_keeps_comments_and_hand_edits() {
        let text = "{\n  // mine\n  \"defaultVerb\": \"copy\", // why\n  \"keybindings\": { \"choose\": \"x\" /* x! */ }\n}\n";
        let before = Settings::parse(text).unwrap();
        let mut after = before.clone();
        after.default_verb = Verb::Move;
        after.days = 7;
        after.keybindings.choose = "c".into();
        let saved = rewrite(text, &before, &after).unwrap();
        for kept in ["// mine", "// why", "/* x! */", "\"move\"", "\"search.days\": 7", "\"c\""] {
            assert!(saved.contains(kept), "{kept} is missing from:\n{saved}");
        }
        assert!(!saved.contains("fontFamily"), "unchanged settings must not be added:\n{saved}");
    }

    #[test]
    fn a_broken_file_is_never_written_to() {
        let folder = tempfile::tempdir().unwrap();
        let file = folder.path().join("settings.jsonc");
        fs::write(&file, "{ \"defaultVreb\": \"copy\" }").unwrap();
        let store = Store::open(file.clone());
        assert!(store.problem.is_some());
        assert!(store.try_edit(|settings| settings.days = 3).is_err());
        assert_eq!(fs::read_to_string(&file).unwrap(), "{ \"defaultVreb\": \"copy\" }");
        // Once mended by hand, changes work again and build on what the file says.
        fs::write(&file, "{ \"defaultVerb\": \"move\" }").unwrap();
        let settings = store.try_edit(|settings| settings.days = 3).unwrap();
        assert_eq!((settings.default_verb, settings.days), (Verb::Move, 3));
        assert_eq!(Settings::load(&file).0, settings);
    }
}
