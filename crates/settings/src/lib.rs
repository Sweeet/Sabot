//! Where settings are kept, and the settings file.
//!
//! Everything here can wait for the disk, so never call it on the UI thread.

mod color;
mod commands;
mod credentials;
mod file;
mod forward;
mod highlights;
mod import;
mod layout;
mod logon;
mod session_settings;
mod sessions;
mod state;
mod text_file;

use std::env;
use std::path::PathBuf;

use serde::{Deserialize, Deserializer, Serialize, de};

pub use color::{Color, Colors};
pub use commands::{
    ButtonList, ButtonPlace, ButtonSet, CommandPiece, CommandText, Does, Key, Library, LibraryFile,
    SavedCommand, SetButton,
};
pub use credentials::{Credential, Credentials, CredentialsFile, SecretKind};
pub use file::{SettingsFile, TEMPLATE};
pub use forward::SavedForward;
pub use highlights::{Find, Highlight, HighlightColor, Highlights, STARTER_LISTS};
pub use import::{Added, Asked, Column, Columns, Destination, Found, Import, Table};
pub use layout::{Edge, LayoutsFile, Pane, Panels, SavedLayout, SavedTab, SavedWindow, Side};
pub use logon::SavedStep;
pub use session_settings::{
    Echo, EnterKey, Flow, KeyFrom, Mark, ParityBit, Protocol, SessionSettings, Setting,
};
pub use sessions::{Folder, Inherited, SavedSession, Sessions, SessionsFile, Template, new_id};
pub use state::{State, StateFile};

const FOLDER: &str = "sabot";

/// The one folder for everything we keep, including known host keys. It may not exist yet.
/// `None` if the system doesn't say where the user's settings go.
pub fn folder() -> Option<PathBuf> {
    let base = if cfg!(windows) {
        absolute("APPDATA")
    } else if cfg!(target_os = "macos") {
        env::home_dir().map(|home| home.join("Library/Application Support"))
    } else {
        absolute("XDG_CONFIG_HOME").or_else(|| env::home_dir().map(|home| home.join(".config")))
    };
    base.map(|base| base.join(FOLDER))
}

fn absolute(variable: &str) -> Option<PathBuf> {
    let path = PathBuf::from(env::var_os(variable)?);
    path.is_absolute().then_some(path)
}

/// Everything in the settings file, with one table for each topic. A setting that the file leaves
/// out has its default. Add new ones to [`TEMPLATE`] too.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Settings {
    pub terminal: Terminal,
    pub keys: Keys,
    pub paste: Paste,
    pub log: Log,
    pub highlights: Highlights,
    pub web: Web,
    pub files: Files,
    pub start: Start,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Terminal {
    pub font: String,
    /// In pixels, before display scaling.
    #[serde(deserialize_with = "font_size")]
    pub font_size: f32,
    /// As a multiple of the font size.
    #[serde(deserialize_with = "line_height")]
    pub line_height: f32,
    pub cursor: CursorStyle,
    pub bell: Bell,
    /// Go back to the newest line when the device prints something.
    pub scroll_on_output: bool,
    /// What SSH and Telnet devices are told, from the next connection on.
    #[serde(deserialize_with = "terminal_name")]
    pub name: String,
    /// The reply when a device asks who the terminal is.
    pub answerback: String,
    pub colors: Colors,
}

impl Terminal {
    /// Ships with the app, so it is always there.
    pub const DEFAULT_FONT: &str = "JetBrains Mono";
    pub const SMALLEST_FONT: f32 = 6.;
    pub const LARGEST_FONT: f32 = 72.;
}

impl Default for Terminal {
    fn default() -> Self {
        Self {
            font: Self::DEFAULT_FONT.into(),
            font_size: 13.,
            line_height: 1.5,
            cursor: CursorStyle::default(),
            bell: Bell::default(),
            scroll_on_output: false,
            name: "xterm-256color".into(),
            answerback: String::new(),
            colors: Colors::default(),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Paste {
    pub copy_on_select: bool,
    /// Show text with line breaks before it is sent.
    pub preview_lines: bool,
    #[serde(deserialize_with = "delay")]
    pub character_delay_ms: u64,
    #[serde(deserialize_with = "delay")]
    pub line_delay_ms: u64,
    #[serde(deserialize_with = "delay")]
    pub serial_character_delay_ms: u64,
    #[serde(deserialize_with = "delay")]
    pub serial_line_delay_ms: u64,
}

impl Paste {
    pub const LONGEST_DELAY_MS: u64 = 60_000;
}

impl Default for Paste {
    fn default() -> Self {
        Self {
            copy_on_select: true,
            preview_lines: true,
            character_delay_ms: 0,
            line_delay_ms: 0,
            serial_character_delay_ms: 0,
            // Many consoles have no flow control and stop listening while they store a line.
            serial_line_delay_ms: 50,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Web {
    /// The address that the text to search for is added to.
    #[serde(deserialize_with = "web_address")]
    pub search: String,
}

impl Default for Web {
    fn default() -> Self {
        Self {
            search: "https://www.google.com/search?q=".into(),
        }
    }
}

/// Logs of what appears in the terminal.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Log {
    /// Start one without being asked.
    pub every_connection: bool,
    /// Start each line with the date and time.
    pub timestamps: bool,
    /// What new files are called, with [`Log::VARIABLES`] in braces. A slash makes a folder.
    #[serde(deserialize_with = "log_file_name")]
    pub file_name: String,
    /// Empty for the usual one.
    pub folder: String,
}

impl Log {
    pub const VARIABLES: [&str; 5] = ["session", "folder", "address", "date", "time"];

    /// Says what is wrong with a name for files, if anything, such as "can't be empty".
    pub fn check_file_name(name: &str) -> Result<(), String> {
        if name.trim().is_empty() {
            return Err("can't be empty".into());
        }
        // What comes before the first brace is only text.
        for part in name.split('{').skip(1) {
            let variable = part.split_once('}').map(|(variable, _)| variable);
            if !variable.is_some_and(|name| Self::VARIABLES.contains(&name)) {
                let known = Self::VARIABLES.map(|name| format!("{{{name}}}")).join(", ");
                return Err(format!("can only have {known} in braces"));
            }
        }
        Ok(())
    }
}

impl Default for Log {
    fn default() -> Self {
        Self {
            every_connection: false,
            timestamps: false,
            file_name: "{session} {date} {time}".into(),
            folder: String::new(),
        }
    }
}

/// Files that are copied from devices.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Files {
    /// Empty for the usual one.
    pub download_folder: String,
}

/// What happens when the app starts.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Start {
    pub tabs: TabsAtStart,
}

/// What to do with the tabs that were open.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TabsAtStart {
    /// Open them, and connect the ones that were connected.
    #[default]
    Connect,
    /// Open them without connecting any.
    Show,
    None,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Keys {
    pub backspace: Backspace,
    /// On a Mac, Option with a key sends Escape and the key instead of a special character. Other
    /// systems always do that with Alt.
    pub option_is_meta: bool,
}

/// The character that the Backspace key sends. Ctrl+Backspace sends the other one.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Backspace {
    #[default]
    Delete,
    CtrlH,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Bell {
    Off,
    #[default]
    Flash,
    Sound,
}

/// Until the device asks for another one.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CursorStyle {
    #[default]
    Block,
    Underline,
    Bar,
}

fn terminal_name<'de, D: Deserializer<'de>>(value: D) -> Result<String, D::Error> {
    let name = String::deserialize(value)?;
    // Telnet names have at most 40 characters.
    if (1..=40).contains(&name.len()) && name.bytes().all(|byte| byte.is_ascii_graphic()) {
        return Ok(name);
    }
    let message = "name must be a terminal name such as \"xterm-256color\" or \"vt220\"";
    Err(de::Error::custom(message))
}

fn web_address<'de, D: Deserializer<'de>>(value: D) -> Result<String, D::Error> {
    let address = String::deserialize(value)?;
    if address.starts_with("https://") || address.starts_with("http://") {
        return Ok(address);
    }
    let message = "search must be a web address that starts with \"https://\"";
    Err(de::Error::custom(message))
}

fn log_file_name<'de, D: Deserializer<'de>>(value: D) -> Result<String, D::Error> {
    let name = String::deserialize(value)?;
    Log::check_file_name(&name).map_err(|error| de::Error::custom(format!("file_name {error}")))?;
    Ok(name)
}

fn font_size<'de, D: Deserializer<'de>>(value: D) -> Result<f32, D::Error> {
    let (smallest, largest) = (Terminal::SMALLEST_FONT, Terminal::LARGEST_FONT);
    number(value, "font_size", smallest, largest)
}

fn line_height<'de, D: Deserializer<'de>>(value: D) -> Result<f32, D::Error> {
    number(value, "line_height", 1., 3.)
}

fn delay<'de, D: Deserializer<'de>>(value: D) -> Result<u64, D::Error> {
    let longest = Paste::LONGEST_DELAY_MS;
    (u64::deserialize(value).ok())
        .filter(|delay| *delay <= longest)
        .ok_or_else(|| {
            de::Error::custom(format!(
                "a delay must be a number of milliseconds from 0 to {longest}"
            ))
        })
}

fn number<'de, D: Deserializer<'de>>(
    value: D,
    name: &str,
    smallest: f32,
    largest: f32,
) -> Result<f32, D::Error> {
    let value = f32::deserialize(value)?;
    if (smallest..=largest).contains(&value) {
        return Ok(value);
    }
    let message = format!("{name} must be a number from {smallest} to {largest}");
    Err(de::Error::custom(message))
}
