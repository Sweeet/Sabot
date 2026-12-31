//! Reads and writes `settings.toml` without losing what the user wrote in it.

use std::fs;
use std::io::{self, ErrorKind, Write as _};
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use toml_edit::{DocumentMut, Item, Table, TableLike, Value};

use crate::{Settings, folder};

const NAME: &str = "settings.toml";

/// What a new file holds: every setting, turned off, with its default.
pub const TEMPLATE: &str = include_str!("template.toml");

#[derive(Clone, Debug)]
pub struct SettingsFile {
    path: PathBuf,
}

impl SettingsFile {
    /// `None` if the system doesn't say where the user's settings go.
    pub fn find() -> Option<Self> {
        Some(Self::at(folder()?.join(NAME)))
    }

    pub fn at(path: PathBuf) -> Self {
        Self { path }
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    /// The defaults if there is no file yet. The error is a sentence for the user that names the
    /// line with the mistake.
    pub fn read(&self) -> Result<Settings, String> {
        match self.text()? {
            Some(text) => parse(&text),
            None => Ok(Settings::default()),
        }
    }

    /// Changes some settings and returns all of them. Comments, order and everything else in the
    /// file stay as they are. A file with a mistake in it is left alone.
    pub fn change(&self, change: impl FnOnce(&mut Settings)) -> Result<Settings, String> {
        // Two changes at once would each write back what they read.
        static CHANGING: Mutex<()> = Mutex::new(());
        let _one_at_a_time = CHANGING.lock().unwrap_or_else(|error| error.into_inner());

        let text = self.text()?.unwrap_or_else(|| TEMPLATE.into());
        let old = parse(&text)?;
        let mut new = old.clone();
        change(&mut new);
        if new == old {
            return Ok(new);
        }
        let mut document: DocumentMut = text.parse().map_err(|error| mistake(&text, &error))?;
        let table = |settings| toml::Table::try_from(settings).map_err(|error| error.to_string());
        write_changes(document.as_table_mut(), &table(&old)?, &table(&new)?);
        self.write(&document.to_string())
            .map_err(|error| self.failed("write", &error))?;
        Ok(new)
    }

    /// Writes a file with every setting turned off, unless there is a file already.
    pub fn create(&self) -> Result<(), String> {
        match self.text()? {
            Some(_) => Ok(()),
            None => self
                .write(TEMPLATE)
                .map_err(|error| self.failed("write", &error)),
        }
    }

    fn text(&self) -> Result<Option<String>, String> {
        match fs::read_to_string(&self.path) {
            // Some editors on Windows put an invisible mark at the start.
            Ok(text) => Ok(Some(text.trim_start_matches('\u{feff}').to_owned())),
            Err(error) if error.kind() == ErrorKind::NotFound => Ok(None),
            Err(error) => Err(self.failed("read", &error)),
        }
    }

    fn failed(&self, what: &str, error: &io::Error) -> String {
        format!("Could not {what} {}: {error}.", self.path.display())
    }

    /// Writes a new file and then puts it in place, so a crash can't leave half of one.
    fn write(&self, text: &str) -> io::Result<()> {
        // A link to a file elsewhere stays a link.
        let path = fs::canonicalize(&self.path).unwrap_or_else(|_| self.path.clone());
        let folder = path.parent().unwrap_or(Path::new("."));
        fs::create_dir_all(folder)?;
        let mut file = tempfile::NamedTempFile::new_in(folder)?;
        file.write_all(text.as_bytes())?;
        file.as_file().sync_all()?;
        file.persist(&path)?;
        Ok(())
    }
}

fn parse(text: &str) -> Result<Settings, String> {
    toml::from_str(text).map_err(|error| {
        let line = line_of(text, error.span());
        // The parser's own messages can have several lines, and only the first says what is wrong.
        let what = error.message().lines().next().unwrap_or_default();
        format!("{NAME}{line}: {what}.")
    })
}

fn mistake(text: &str, error: &toml_edit::TomlError) -> String {
    let line = line_of(text, error.span());
    format!("{NAME}{line}: {}.", error.message())
}

fn line_of(text: &str, span: Option<std::ops::Range<usize>>) -> String {
    let Some(span) = span else {
        return String::new();
    };
    let before = &text.as_bytes()[..span.start.min(text.len())];
    let line = 1 + before.iter().filter(|byte| **byte == b'\n').count();
    format!(", line {line}")
}

/// Puts what differs between `old` and `new` into the file's table.
fn write_changes(file: &mut dyn TableLike, old: &toml::Table, new: &toml::Table) {
    for key in old.keys().filter(|key| !new.contains_key(*key)) {
        file.remove(key);
    }
    for (key, value) in new {
        let before = old.get(key);
        if before == Some(value) {
            continue;
        }
        if let toml::Value::Table(value) = value {
            let empty = toml::Table::new();
            let before = before.and_then(toml::Value::as_table).unwrap_or(&empty);
            let inner = file.entry(key).or_insert_with(|| Item::Table(Table::new()));
            if let Some(inner) = inner.as_table_like_mut() {
                write_changes(inner, before, value);
            }
            continue;
        }
        let Ok(mut value) = value.to_string().parse::<Value>() else {
            continue;
        };
        match file.get_mut(key) {
            // The spaces and the comment after the old value stay.
            Some(Item::Value(written)) => {
                *value.decor_mut() = written.decor().clone();
                *written = value;
            }
            _ => {
                file.insert(key, Item::Value(value));
            }
        }
    }
}
