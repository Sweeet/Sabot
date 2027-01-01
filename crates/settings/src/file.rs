//! Reads and writes `settings.toml` without losing what the user wrote in it.

use std::path::{Path, PathBuf};
use std::sync::Mutex;

use toml_edit::DocumentMut;

use crate::text_file::{TextFile, mistake, parse, write_changes};
use crate::{Settings, folder};

const NAME: &str = "settings.toml";

/// What a new file holds: every setting, turned off, with its default.
pub const TEMPLATE: &str = include_str!("template.toml");

#[derive(Clone, Debug)]
pub struct SettingsFile(TextFile);

impl SettingsFile {
    /// `None` if the system doesn't say where the user's settings go.
    pub fn find() -> Option<Self> {
        Some(Self::at(folder()?.join(NAME)))
    }

    pub fn at(path: PathBuf) -> Self {
        Self(TextFile::at(path))
    }

    pub fn path(&self) -> &Path {
        self.0.path()
    }

    /// The defaults if there is no file yet. The error is a sentence for the user that names the
    /// line with the mistake.
    pub fn read(&self) -> Result<Settings, String> {
        match self.0.text()? {
            Some(text) => parse(NAME, &text),
            None => Ok(Settings::default()),
        }
    }

    /// Changes some settings and returns all of them. Comments, order and everything else in the
    /// file stay as they are. A file with a mistake in it is left alone.
    pub fn change(&self, change: impl FnOnce(&mut Settings)) -> Result<Settings, String> {
        // Two changes at once would each write back what they read.
        static CHANGING: Mutex<()> = Mutex::new(());
        let _one_at_a_time = CHANGING.lock().unwrap_or_else(|error| error.into_inner());

        let text = self.0.text()?.unwrap_or_else(|| TEMPLATE.into());
        let old: Settings = parse(NAME, &text)?;
        let mut new = old.clone();
        change(&mut new);
        if new == old {
            return Ok(new);
        }
        let mut document: DocumentMut =
            text.parse().map_err(|error| mistake(NAME, &text, &error))?;
        let table = |settings: &Settings| {
            toml::Table::try_from(settings).map_err(|error| error.to_string())
        };
        write_changes(document.as_table_mut(), &table(&old)?, &table(&new)?);
        self.0.write(&document.to_string())?;
        Ok(new)
    }

    /// Writes a file with every setting turned off, unless there is a file already.
    pub fn create(&self) -> Result<(), String> {
        match self.0.text()? {
            Some(_) => Ok(()),
            None => self.0.write(TEMPLATE),
        }
    }
}
