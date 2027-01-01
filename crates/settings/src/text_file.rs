//! What all of our files have in common: TOML that people may edit too.

use std::collections::{HashMap, HashSet};
use std::fs;
use std::io::{self, ErrorKind, Write as _};
use std::path::{Path, PathBuf};

use serde::{Serialize, de::DeserializeOwned};
use toml_edit::{ArrayOfTables, DocumentMut, InlineTable, Item, Table, TableLike, Value};

#[derive(Clone, Debug)]
pub struct TextFile {
    path: PathBuf,
}

impl TextFile {
    pub fn at(path: PathBuf) -> Self {
        Self { path }
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn text(&self) -> Result<Option<String>, String> {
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
    pub fn write(&self, text: &str) -> Result<(), String> {
        (self.try_to_write(text)).map_err(|error| self.failed("write", &error))
    }

    fn try_to_write(&self, text: &str) -> io::Result<()> {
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

/// `name` is the file's, for the message.
pub fn parse<T: DeserializeOwned>(name: &str, text: &str) -> Result<T, String> {
    toml::from_str(text).map_err(|error| {
        let line = line_of(text, error.span());
        // The parser's own messages can have several lines, and only the first says what is wrong.
        let what = error.message().lines().next().unwrap_or_default();
        format!("{name}{line}: {what}.")
    })
}

pub fn mistake(name: &str, text: &str, error: &toml_edit::TomlError) -> String {
    let line = line_of(text, error.span());
    format!("{name}{line}: {}.", error.message())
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
pub fn write_changes(file: &mut dyn TableLike, old: &toml::Table, new: &toml::Table) {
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

/// Something in a file that is a list of things, each with its own ID.
pub trait Entry: PartialEq + Serialize {
    fn id(&self) -> &str;
}

/// Puts what differs between `old` and `new` into the list called `key`, such as every `[[session]]`.
/// Comments and entries that stay the same are kept as they are. `name` is the file's, for messages.
pub fn write_entries<T: Entry>(
    name: &str,
    document: &mut DocumentMut,
    key: &str,
    old: &[T],
    new: &[T],
) -> Result<(), String> {
    if old == new {
        return Ok(());
    }
    let item = document
        .entry(key)
        .or_insert_with(|| Item::ArrayOfTables(ArrayOfTables::new()));
    // The list can also be written as `session = [{ ... }]`.
    if let Ok(tables) = std::mem::take(item).into_array_of_tables() {
        *item = Item::ArrayOfTables(tables);
    }
    let tables = item
        .as_array_of_tables_mut()
        .ok_or_else(|| format!("{name}: \"{key}\" is not a list."))?;

    let id_of = |table: &Table| Some(table.get("id")?.as_str()?.to_owned());
    let before: HashMap<&str, &T> = old.iter().map(|entry| (entry.id(), entry)).collect();
    let after: HashSet<&str> = new.iter().map(Entry::id).collect();
    tables.retain(|table| id_of(table).is_some_and(|id| after.contains(id.as_str())));
    let places: HashMap<String, usize> = (tables.iter().enumerate())
        .filter_map(|(index, table)| Some((id_of(table)?, index)))
        .collect();
    let as_table = |entry: &T| toml::Table::try_from(entry).map_err(|error| error.to_string());
    for entry in new {
        let old = before.get(entry.id());
        if old.is_some_and(|old| *old == entry) {
            continue;
        }
        let old = old.map(|old| as_table(old)).transpose()?;
        let old = old.unwrap_or_default();
        let place = places.get(entry.id()).copied();
        match place.and_then(|index| tables.get_mut(index)) {
            Some(table) => {
                let new = as_table(entry)?;
                // A table in an entry goes on one line, so that the entry stays one block.
                for (key, _) in new.iter().filter(|(_, value)| value.is_table()) {
                    (table.entry(key)).or_insert_with(|| InlineTable::new().into());
                }
                write_changes(table, &old, &new);
            }
            None => {
                // As text, which keeps the order of the fields.
                let text = toml::to_string(entry).map_err(|error| error.to_string())?;
                let entry: DocumentMut =
                    text.parse().map_err(|error| mistake(name, &text, &error))?;
                let mut table = entry.as_table().clone();
                let long = |item: &Item| item.is_table() || item.is_array_of_tables();
                for (mut key, item) in table.iter_mut().filter(|(_, item)| long(item)) {
                    item.make_value();
                    key.fmt();
                }
                table.set_position(None);
                table.decor_mut().set_prefix("\n");
                tables.push(table);
            }
        }
    }
    Ok(())
}
