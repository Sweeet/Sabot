//! Saved sessions and their folders, and the file that holds them.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::hash::{BuildHasher as _, RandomState};
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use serde::{Deserialize, Deserializer, Serialize, de};
use toml_edit::DocumentMut;

use crate::credentials::Credentials;
use crate::folder;
use crate::forward::SavedForward;
use crate::text_file::{Entry, TextFile, mistake, parse, write_entries};

const NAME: &str = "sessions.toml";

const HEADING: &str = "\
# Saved sessions and their folders. You can edit this file while the app runs.
# In an entry you add, the id can be any text that no other entry uses.
# Passwords are never kept here.
";

const EXPORT_HEADING: &str = "\
# Exported sessions and their folders. Import this file to add them to others.
# It has no passwords.

";

/// Everything in the file, in its order.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Sessions {
    #[serde(rename = "folder")]
    pub folders: Vec<Folder>,
    #[serde(rename = "session")]
    pub sessions: Vec<SavedSession>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Folder {
    pub id: String,
    pub name: String,
    /// The folder that this one is in.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct SavedSession {
    pub id: String,
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub folder: Option<String>,
    /// A name or IP address without user and port, or a serial port such as `COM3`.
    pub address: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub notes: String,
    #[serde(flatten)]
    pub settings: SessionSettings,
    /// Misspelled settings end up here, and count as mistakes.
    #[serde(flatten, skip_serializing)]
    pub unknown: BTreeMap<String, toml::Value>,
}

/// How to connect. What is `None` has its default.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct SessionSettings {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub protocol: Option<Protocol>,
    #[serde(
        skip_serializing_if = "Option::is_none",
        deserialize_with = "port_number"
    )]
    pub port: Option<u16>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub user: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub key: Option<KeyFrom>,
    /// For [`KeyFrom::File`].
    #[serde(skip_serializing_if = "Option::is_none")]
    pub key_file: Option<String>,
    /// Open the device's files over SSH instead of a terminal.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub files_only: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub old_algorithms: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub local_echo: Option<Echo>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub enter: Option<EnterKey>,
    #[serde(skip_serializing_if = "Option::is_none", deserialize_with = "speed")]
    pub baud_rate: Option<u32>,
    #[serde(
        skip_serializing_if = "Option::is_none",
        deserialize_with = "data_bits"
    )]
    pub data_bits: Option<u8>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub parity: Option<ParityBit>,
    #[serde(
        skip_serializing_if = "Option::is_none",
        deserialize_with = "stop_bits"
    )]
    pub stop_bits: Option<u8>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub flow_control: Option<Flow>,
    /// Sent when nothing was typed for a while. Without it, nothing is sent.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub idle_text: Option<String>,
    #[serde(
        skip_serializing_if = "Option::is_none",
        deserialize_with = "idle_minutes"
    )]
    pub idle_minutes: Option<u32>,
    /// The ID of a saved credential.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub credential: Option<String>,
    /// Ports that are forwarded whenever the session connects over SSH.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub forwards: Option<Vec<SavedForward>>,
    /// Connect again after the connection is lost.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub auto_reconnect: Option<bool>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Protocol {
    #[default]
    Ssh,
    Telnet,
    Serial,
}

/// Where the key for an SSH login comes from.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum KeyFrom {
    #[default]
    Agent,
    File,
    None,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Echo {
    #[default]
    Auto,
    On,
    Off,
}

/// What the Enter key sends.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EnterKey {
    #[default]
    Cr,
    Crlf,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ParityBit {
    #[default]
    None,
    Even,
    Odd,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Flow {
    #[default]
    None,
    Hardware,
    Software,
}

/// A new ID for a folder or session. It only has to differ from the others in one file.
pub fn new_id() -> String {
    const CHARACTERS: &[u8; 32] = b"abcdefghijkmnpqrstuvwxyz23456789";
    // The standard library's hasher is the one source of chance that needs no other crate.
    let mut chance = RandomState::new().hash_one(std::time::Instant::now());
    let mut id = String::new();
    for _ in 0..10 {
        id.push(CHARACTERS[(chance % 32) as usize].into());
        chance /= 32;
    }
    id
}

impl Sessions {
    pub fn folder(&self, id: &str) -> Option<&Folder> {
        self.folders.iter().find(|folder| folder.id == id)
    }

    pub fn session(&self, id: &str) -> Option<&SavedSession> {
        self.sessions.iter().find(|session| session.id == id)
    }

    /// Replaces the folder with the same ID, or adds a new one. Refused if it would end up inside
    /// itself.
    pub fn put_folder(&mut self, folder: Folder) -> bool {
        let inside = folder.parent.as_deref().is_some_and(|parent| {
            self.folder(parent).is_none() || self.is_inside(parent, &folder.id)
        });
        if !inside {
            match self.folders.iter_mut().find(|old| old.id == folder.id) {
                Some(old) => *old = folder,
                None => self.folders.push(folder),
            }
        }
        !inside
    }

    /// Replaces the session with the same ID, or adds a new one.
    pub fn put_session(&mut self, session: SavedSession) {
        match self.sessions.iter_mut().find(|old| old.id == session.id) {
            Some(old) => *old = session,
            None => self.sessions.push(session),
        }
    }

    /// Puts a folder or session into another folder, or at the top. Refused if a folder would end
    /// up inside itself.
    pub fn move_to(&mut self, id: &str, folder: Option<&str>) -> bool {
        if folder.is_some_and(|folder| self.folder(folder).is_none()) {
            return false;
        }
        if let Some(session) = self.sessions.iter_mut().find(|session| session.id == id) {
            session.folder = folder.map(Into::into);
            return true;
        }
        match self.folder(id).cloned() {
            Some(moved) => self.put_folder(Folder {
                parent: folder.map(Into::into),
                ..moved
            }),
            None => false,
        }
    }

    /// Removes a session, or a folder with everything in it.
    pub fn remove(&mut self, id: &str) {
        let gone = self.folders_in(id);
        self.sessions.retain(|session| {
            let folder = session.folder.as_deref();
            session.id != id && !folder.is_some_and(|folder| gone.contains(folder))
        });
        self.folders.retain(|folder| !gone.contains(&folder.id));
    }

    /// How many sessions are in a folder and the folders in it.
    pub fn count_in(&self, folder: &str) -> usize {
        let folders = self.folders_in(folder);
        let inside = |session: &&SavedSession| {
            let folder = session.folder.as_ref();
            folder.is_some_and(|folder| folders.contains(folder))
        };
        self.sessions.iter().filter(inside).count()
    }

    /// How many sessions log in with a credential.
    pub fn count_using(&self, credential: &str) -> usize {
        let uses =
            |session: &&SavedSession| session.settings.credential.as_deref() == Some(credential);
        self.sessions.iter().filter(uses).count()
    }

    /// The names from the top down to a folder.
    pub fn path(&self, folder: &str) -> Vec<&str> {
        let mut path: Vec<_> = (self.way_up(folder))
            .map(|folder| folder.name.as_str())
            .collect();
        path.reverse();
        path
    }

    /// A folder, and then every folder that it is in.
    pub fn way_up<'a>(&'a self, folder: &str) -> impl Iterator<Item = &'a Folder> {
        let next = |folder: &&'a Folder| self.folder(folder.parent.as_deref()?);
        // There can't be a circle in a file that was read, and this ends in any case.
        std::iter::successors(self.folder(folder), next).take(self.folders.len())
    }

    /// A folder with everything in it, or all there is. For an export.
    pub fn part(&self, folder: Option<&str>) -> Self {
        let Some(top) = folder else {
            return self.clone();
        };
        let inside = self.folders_in(top);
        let folders = self.folders.iter().filter(|f| inside.contains(&f.id));
        let in_folder = |session: &&SavedSession| {
            let folder = session.folder.as_ref();
            folder.is_some_and(|folder| inside.contains(folder))
        };
        Self {
            folders: folders
                .map(|folder| Folder {
                    parent: folder.parent.clone().filter(|_| folder.id != top),
                    ..folder.clone()
                })
                .collect(),
            sessions: self.sessions.iter().filter(in_folder).cloned().collect(),
        }
    }

    /// Writes them to a file of their own, which can be imported again. Credentials are there by
    /// name, because their IDs mean nothing elsewhere. The error is a sentence for the user.
    pub fn export(&self, path: &Path, credentials: &Credentials) -> Result<(), String> {
        let mut sessions = self.clone();
        for session in &mut sessions.sessions {
            let id = session.settings.credential.take();
            let credential = id.and_then(|id| credentials.get(&id));
            session.settings.credential = credential.map(|credential| credential.name.clone());
        }
        let text =
            toml::to_string(&sessions).map_err(|error| format!("Could not export: {error}."))?;
        TextFile::at(path.into()).write(&format!("{EXPORT_HEADING}{text}"))
    }

    fn is_inside(&self, folder: &str, outer: &str) -> bool {
        self.way_up(folder).any(|folder| folder.id == outer)
    }

    /// The IDs of a folder and of all folders in it. Empty if there is no such folder.
    fn folders_in(&self, id: &str) -> HashSet<String> {
        let inside = |folder: &&Folder| self.is_inside(&folder.id, id);
        let folders = self.folders.iter().filter(inside);
        folders.map(|folder| folder.id.clone()).collect()
    }

    /// The error is the rest of a sentence, without its period.
    pub(crate) fn check(&self) -> Result<(), String> {
        let mut ids = HashSet::new();
        let folders = self.folders.iter().map(|folder| (&folder.id, &folder.name));
        let sessions = (self.sessions.iter()).map(|session| (&session.id, &session.name));
        for (id, name) in folders.chain(sessions) {
            if name.trim().is_empty() {
                return Err(format!("the entry with the id \"{id}\" has no name"));
            }
            if id.is_empty() {
                return Err(format!("\"{name}\" has an empty id"));
            }
            if !ids.insert(id) {
                return Err(format!("the id \"{id}\" is there twice"));
            }
        }
        let parents: HashMap<&str, Option<&str>> = (self.folders.iter())
            .map(|folder| (folder.id.as_str(), folder.parent.as_deref()))
            .collect();
        for session in &self.sessions {
            if let Some(setting) = session.unknown.keys().next() {
                let name = &session.name;
                return Err(format!("\"{name}\" has an unknown setting, \"{setting}\""));
            }
            if let Some(folder) = &session.folder
                && !parents.contains_key(folder.as_str())
            {
                let name = &session.name;
                return Err(format!(
                    "\"{name}\" is in the folder \"{folder}\", which isn't there"
                ));
            }
        }
        for folder in &self.folders {
            let (mut at, mut steps) = (folder.parent.as_deref(), 0);
            while let Some(parent) = at {
                let name = &folder.name;
                let Some(next) = parents.get(parent) else {
                    return Err(format!(
                        "\"{name}\" is in the folder \"{parent}\", which isn't there"
                    ));
                };
                steps += 1;
                if steps > parents.len() {
                    return Err(format!("the folder \"{name}\" is inside itself"));
                }
                at = *next;
            }
        }
        Ok(())
    }
}

#[derive(Clone, Debug)]
pub struct SessionsFile(TextFile);

impl SessionsFile {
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

    /// Nothing if there is no file yet. The error is a sentence for the user.
    pub fn read(&self) -> Result<Sessions, String> {
        match self.0.text()? {
            Some(text) => read(&text),
            None => Ok(Sessions::default()),
        }
    }

    /// Changes what is in the file now, and returns all of it. Comments, order and every entry that
    /// stays the same are kept as they are. A file with a mistake in it is left alone.
    pub fn change(&self, change: impl FnOnce(&mut Sessions)) -> Result<Sessions, String> {
        // Two changes at once would each write back what they read.
        static CHANGING: Mutex<()> = Mutex::new(());
        let _one_at_a_time = CHANGING.lock().unwrap_or_else(|error| error.into_inner());

        let text = self.0.text()?;
        let is_new = text.is_none();
        let text = text.unwrap_or_default();
        let old = read(&text)?;
        let mut new = old.clone();
        change(&mut new);
        if new == old {
            return Ok(new);
        }
        new.check()
            .map_err(|error| format!("{NAME} did not change, because {error}."))?;
        let mut document: DocumentMut =
            text.parse().map_err(|error| mistake(NAME, &text, &error))?;
        write_entries(NAME, &mut document, "folder", &old.folders, &new.folders)?;
        write_entries(NAME, &mut document, "session", &old.sessions, &new.sessions)?;
        let heading = if is_new { HEADING } else { "" };
        self.0.write(&format!("{heading}{document}"))?;
        Ok(new)
    }
}

fn read(text: &str) -> Result<Sessions, String> {
    let sessions: Sessions = parse(NAME, text)?;
    sessions
        .check()
        .map_err(|error| format!("{NAME}: {error}."))?;
    Ok(sessions)
}

impl Entry for Folder {
    fn id(&self) -> &str {
        &self.id
    }
}

impl Entry for SavedSession {
    fn id(&self) -> &str {
        &self.id
    }
}

fn limited<'de, D, T>(
    value: D,
    fits: impl Fn(&T) -> bool,
    what: &str,
) -> Result<Option<T>, D::Error>
where
    D: Deserializer<'de>,
    T: Deserialize<'de>,
{
    (T::deserialize(value).ok().filter(fits))
        .map(Some)
        .ok_or_else(|| de::Error::custom(what))
}

fn port_number<'de, D: Deserializer<'de>>(value: D) -> Result<Option<u16>, D::Error> {
    limited(
        value,
        |port| *port != 0,
        "port must be a number from 1 to 65535",
    )
}

fn speed<'de, D: Deserializer<'de>>(value: D) -> Result<Option<u32>, D::Error> {
    limited(
        value,
        |baud| *baud >= 50,
        "baud_rate must be a number, such as 9600",
    )
}

fn data_bits<'de, D: Deserializer<'de>>(value: D) -> Result<Option<u8>, D::Error> {
    limited(
        value,
        |bits| (5..=8).contains(bits),
        "data_bits must be 5, 6, 7 or 8",
    )
}

fn stop_bits<'de, D: Deserializer<'de>>(value: D) -> Result<Option<u8>, D::Error> {
    limited(
        value,
        |bits| (1..=2).contains(bits),
        "stop_bits must be 1 or 2",
    )
}

fn idle_minutes<'de, D: Deserializer<'de>>(value: D) -> Result<Option<u32>, D::Error> {
    let what = "idle_minutes must be a number from 1 to 1440";
    limited(value, |minutes| (1..=1440).contains(minutes), what)
}
