//! Where settings are kept, and the settings file.
//!
//! Everything here can wait for the disk, so never call it on the UI thread.

mod color;
mod file;

use std::env;
use std::path::PathBuf;

use serde::{Deserialize, Deserializer, Serialize, de};

pub use color::{Color, Colors};
pub use file::{SettingsFile, TEMPLATE};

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
    pub paste: Paste,
    pub log: Log,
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

/// Logs of what appears in the terminal.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Log {
    /// Start one without being asked.
    pub every_connection: bool,
    /// Empty for the usual one.
    pub folder: String,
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
