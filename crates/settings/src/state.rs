//! How the window was left. Nothing here is a choice that anyone would miss for long.

use serde::{Deserialize, Serialize};

use crate::folder;
use crate::text_file::{TextFile, parse};

const NAME: &str = "state.toml";

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct State {
    pub sidebar: bool,
    /// In pixels, before display scaling.
    pub sidebar_width: f32,
    /// The headings of the sidebar's sections that aren't folded.
    pub open_sections: Vec<String>,
    /// The IDs of the session folders that show what they hold.
    pub open_folders: Vec<String>,
    /// Show names that start with a dot in the file browser.
    pub hidden_files: bool,
    pub button_bar: bool,
    pub button_rows: u8,
    /// The ID of a button set that stays when another terminal is used. Without it, the bar follows
    /// the terminal.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub kept_button_set: Option<String>,
}

impl Default for State {
    fn default() -> Self {
        Self {
            sidebar: true,
            sidebar_width: 190.,
            open_sections: vec!["Sessions".into()],
            open_folders: vec![],
            hidden_files: false,
            button_bar: true,
            button_rows: 1,
            kept_button_set: None,
        }
    }
}

#[derive(Clone, Debug)]
pub struct StateFile(TextFile);

impl StateFile {
    /// `None` if the system doesn't say where the user's settings go.
    pub fn find() -> Option<Self> {
        Some(Self(TextFile::at(folder()?.join(NAME))))
    }

    /// The defaults if the file is missing or damaged.
    pub fn read(&self) -> State {
        let text = self.0.text().ok().flatten();
        text.and_then(|text| parse(NAME, &text).ok())
            .unwrap_or_default()
    }

    pub fn write(&self, state: &State) -> Result<(), String> {
        let text = toml::to_string(state).map_err(|error| error.to_string())?;
        self.0.write(&format!(
            "# How the window was left. It is safe to delete this file.\n{text}"
        ))
    }
}
