//! How the window was left. Nothing here is a choice that anyone would miss for long.

use std::fs::{self, File, TryLockError};
use std::path::PathBuf;

use serde::{Deserialize, Serialize};

use crate::text_file::{TextFile, parse};
use crate::{Panels, SavedWindow, folder};

const NAME: &str = "state.toml";

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct State {
    /// Nothing can be dragged to another place or size.
    pub locked: bool,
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
    pub panels: Panels,
    /// The ones that are open, or that were when the app ended.
    pub windows: Vec<SavedWindow>,
}

impl Default for State {
    fn default() -> Self {
        Self {
            locked: false,
            open_folders: vec![],
            hidden_files: false,
            button_bar: true,
            button_rows: 1,
            kept_button_set: None,
            panels: Panels::default(),
            windows: vec![],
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

    pub fn at(path: PathBuf) -> Self {
        Self(TextFile::at(path))
    }

    /// The defaults if the file is missing or damaged.
    pub fn read(&self) -> State {
        let text = self.0.text().ok().flatten();
        text.and_then(|text| parse(NAME, &text).ok())
            .unwrap_or_default()
    }

    /// `None` if another copy of the app has it. Ends when the file is dropped.
    pub fn claim(&self) -> Option<File> {
        let path = self.0.path().with_extension("lock");
        let folder = path.parent()?;
        fs::create_dir_all(folder).ok()?;
        let mut options = File::options();
        let file = options.write(true).create(true).truncate(false).open(&path);
        let file = file.ok()?;
        match file.try_lock() {
            // Some network folders can't lock anything.
            Ok(()) | Err(TryLockError::Error(_)) => Some(file),
            Err(TryLockError::WouldBlock) => None,
        }
    }

    pub fn write(&self, state: &State) -> Result<(), String> {
        let text = toml::to_string(state).map_err(|error| error.to_string())?;
        self.0.write(&format!(
            "# How the window was left. It is safe to delete this file.\n{text}"
        ))
    }
}
