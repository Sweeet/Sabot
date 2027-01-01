//! Reads sessions from files that other programs wrote, and from our own exports.
//!
//! What the file contains decides how it is read, not its name. Secrets are never taken over.

mod bookmarks;
mod registry;
mod table;
mod xml;

use std::borrow::Cow;
use std::collections::{BTreeMap, BTreeSet, HashMap, hash_map};
use std::fs;
use std::path::Path;

use encoding_rs::{Encoding, UTF_8, WINDOWS_1252};

use crate::credentials::Credentials;
use crate::session_settings::{KeyFrom, Protocol, SessionSettings};
use crate::sessions::{Folder, SavedSession, Sessions, new_id};
use crate::text_file::parse;

pub use table::{Column, Columns, Table};

/// Far more than any list of sessions needs.
const LARGEST: u64 = 200 * 1024 * 1024;

/// What an import file holds.
#[derive(Clone, Debug)]
pub enum Import {
    Sessions(Found),
    /// The user can choose which column is which.
    Table(Table),
}

/// The sessions of a file, before they join the saved ones.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Found {
    /// With new IDs.
    pub sessions: Sessions,
    /// The names of what can't come in, by reason, such as "no address".
    pub skipped: BTreeMap<String, Vec<String>>,
    /// What the file has and we don't, each once.
    pub left_out: BTreeSet<String>,
    /// How many sessions had a password, which stays behind.
    pub passwords: usize,
}

/// The credentials that the sessions and folders of a file ask for, by name.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Asked {
    pub saved: BTreeSet<String>,
    /// Not on this computer, or there are several with the name.
    pub missing: BTreeSet<String>,
}

/// Where an import goes.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Destination {
    /// `None` is the top level.
    Folder(Option<String>),
    /// A folder at the top level with this name. The ID is for when there is none yet.
    Named { id: String, name: String },
}

/// What an import changed.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Added {
    pub sessions: usize,
    pub folders: usize,
    /// Sessions that were there already, with the same folder, name and address.
    pub duplicates: usize,
}

impl Import {
    /// The error is a sentence for the user.
    pub fn read(path: &Path) -> Result<Self, String> {
        let failed = |error| format!("Could not read {}: {error}.", path.display());
        if fs::metadata(path).map_err(failed)?.len() > LARGEST {
            return Err("This file is too large to be a list of sessions.".into());
        }
        Self::from_bytes(&fs::read(path).map_err(failed)?)
    }

    pub fn from_bytes(bytes: &[u8]) -> Result<Self, String> {
        let text = decode(bytes);
        let text = text.trim_start();
        if text.contains('\0') {
            return Err("This file isn't text, so it has no sessions that can be read.".into());
        }
        let has_line = |starts: &[&str]| {
            let mut lines = text.lines().map(str::trim_start);
            lines.any(|line| starts.iter().any(|start| line.starts_with(start)))
        };
        let found = if text.starts_with('<') {
            xml::read(text)?
        } else if text.starts_with("Windows Registry Editor") || text.starts_with("REGEDIT4") {
            registry::read(text)
        } else if has_line(&["[Bookmarks"]) {
            bookmarks::read(text)
        } else if has_line(&["[[session]]", "[[folder]]"]) {
            own(text)?
        } else {
            return Table::read(text).map(Self::Table);
        };
        if found.sessions.sessions.is_empty() && found.skipped.is_empty() {
            return Err("No sessions were found in this file.".into());
        }
        Ok(Self::Sessions(found))
    }
}

/// Files from Windows are often UTF-16, or in its old Western encoding.
fn decode(bytes: &[u8]) -> Cow<'_, str> {
    if let Some((encoding, _)) = Encoding::for_bom(bytes) {
        return encoding.decode(bytes).0;
    }
    (UTF_8.decode_without_bom_handling_and_without_replacement(bytes))
        .unwrap_or_else(|| WINDOWS_1252.decode(bytes).0)
}

/// Our own export, or a whole `sessions.toml`.
fn own(text: &str) -> Result<Found, String> {
    let mut sessions: Sessions = parse("This file", text)?;
    let mut found = Found::default();
    let unknown = (sessions
        .folders
        .iter_mut()
        .map(|folder| &mut folder.unknown))
    .chain(
        sessions
            .sessions
            .iter_mut()
            .map(|session| &mut session.unknown),
    );
    for unknown in unknown {
        found.left_out.extend(std::mem::take(unknown).into_keys());
    }
    if !std::mem::take(&mut sessions.templates).is_empty() {
        found.left_out.insert("template".into());
    }
    (sessions.check()).map_err(|error| format!("This file has a mistake: {error}."))?;
    // The same IDs may be in use here.
    let ids: HashMap<String, String> = (sessions.folders.iter().map(|folder| &folder.id))
        .chain(sessions.sessions.iter().map(|session| &session.id))
        .map(|id| (id.clone(), new_id()))
        .collect();
    let new = |id: &String| ids.get(id).cloned();
    // A jump host that isn't in the file may still be here.
    let change = |settings: &mut SessionSettings| {
        if let Some(new) = settings.jump_host.as_ref().and_then(new) {
            settings.jump_host = Some(new);
        }
    };
    for folder in &mut sessions.folders {
        folder.id = new(&folder.id).unwrap_or_else(new_id);
        folder.parent = folder.parent.as_ref().and_then(new);
        change(&mut folder.settings);
    }
    for session in &mut sessions.sessions {
        session.id = new(&session.id).unwrap_or_else(new_id);
        session.folder = session.folder.as_ref().and_then(new);
        change(&mut session.settings);
    }
    found.sessions = sessions;
    Ok(found)
}

impl Found {
    /// Points sessions and folders to the credentials saved here, or to none if that isn't allowed. The user
    /// has to allow it, because the file decides to which address a saved password would go.
    pub fn link_credentials(&mut self, credentials: &Credentials, allowed: bool) -> Asked {
        let mut asked = Asked::default();
        self.sessions.change_credentials(|wanted| {
            // A copy of sessions.toml has IDs instead of names.
            let mut named = credentials.all.iter().filter(|one| one.name == wanted);
            let found = match (credentials.get(wanted), named.next(), named.next()) {
                (Some(credential), ..) | (None, Some(credential), None) => credential,
                _ => {
                    asked.missing.insert(wanted.into());
                    return None;
                }
            };
            asked.saved.insert(found.name.clone());
            allowed.then(|| found.id.clone())
        });
        asked
    }

    fn skip(&mut self, name: &str, why: impl Into<String>) {
        let names = self.skipped.entry(why.into()).or_default();
        names.push(name.trim().into());
    }
}

/// Collects sessions whose folders are given by name.
#[derive(Default)]
struct Builder {
    found: Found,
    /// The ID for each path.
    folders: HashMap<Vec<String>, String>,
}

impl Builder {
    fn folder<S: AsRef<str>>(&mut self, path: &[S]) -> Option<String> {
        let names = path.iter().map(|name| name.as_ref().trim());
        let mut at = vec![];
        let mut parent = None;
        for name in names.filter(|name| !name.is_empty()) {
            at.push(name.to_owned());
            let id = match self.folders.get(&at) {
                Some(id) => id.clone(),
                None => {
                    let id = new_id();
                    self.found.sessions.folders.push(Folder {
                        id: id.clone(),
                        name: name.into(),
                        parent,
                        ..Folder::default()
                    });
                    self.folders.insert(at.clone(), id.clone());
                    id
                }
            };
            parent = Some(id);
        }
        parent
    }

    /// Adds a session, or skips it if its address can't be used. An address such as
    /// `user@host:port` is split, but a user and port of their own win.
    fn add<S: AsRef<str>>(
        &mut self,
        path: &[S],
        name: &str,
        address: &str,
        notes: &str,
        mut settings: SessionSettings,
    ) {
        let (name, address) = (name.trim(), address.trim());
        settings.user = (settings.user)
            .map(|user| user.trim().to_owned())
            .filter(|user| !user.is_empty());
        if address.is_empty() {
            return self.found.skip(name, "no address");
        }
        let protocol = settings.protocol.unwrap_or_default();
        let address = match protocol {
            Protocol::Serial => address.to_owned(),
            Protocol::Ssh | Protocol::Telnet => match split(address, &mut settings) {
                Some(host) => host,
                None => {
                    let name = if name.is_empty() { address } else { name };
                    return self.found.skip(name, "not a valid address");
                }
            },
        };
        let usual_port = match protocol {
            Protocol::Ssh => {
                settings.protocol = None;
                Some(22)
            }
            Protocol::Telnet => {
                // Telnet has no user of its own.
                settings.user = None;
                Some(23)
            }
            Protocol::Serial => {
                (settings.port, settings.user) = (None, None);
                None
            }
        };
        settings.port = settings.port.filter(|port| Some(*port) != usual_port);
        let session = SavedSession {
            id: new_id(),
            name: if name.is_empty() { &address } else { name }.into(),
            folder: self.folder(path),
            notes: notes.trim().into(),
            settings,
            address,
            ..SavedSession::default()
        };
        self.found.sessions.sessions.push(session);
    }

    fn leave_out(&mut self, what: &str) {
        if !self.found.left_out.contains(what) {
            self.found.left_out.insert(what.into());
        }
    }
}

/// Moves the user and port out of an address. `None` if the rest isn't a host.
fn split(address: &str, settings: &mut SessionSettings) -> Option<String> {
    let address = ["ssh://", "telnet://"]
        .iter()
        .find_map(|scheme| address.strip_prefix(scheme))
        .unwrap_or(address)
        .trim_end_matches('/');
    let place = match address.rsplit_once('@') {
        Some((user, place)) => {
            if !user.is_empty() {
                settings.user.get_or_insert_with(|| user.into());
            }
            place
        }
        None => address,
    };
    let (host, port) = match place.strip_prefix('[') {
        Some(rest) => {
            let (host, after) = rest.split_once(']')?;
            (host, after.strip_prefix(':'))
        }
        // More than one colon is an IPv6 address.
        None => match place.split_once(':') {
            Some((host, port)) if !port.contains(':') => (host, Some(port)),
            _ => (place, None),
        },
    };
    if let Some(port) = port {
        let port = port.parse().ok().filter(|port| *port != 0)?;
        settings.port.get_or_insert(port);
    }
    let wrong = |char: char| char.is_whitespace() || char.is_control() || "/\\,;".contains(char);
    (!host.is_empty() && !host.contains(wrong)).then(|| host.to_owned())
}

fn port(text: &str) -> Option<u16> {
    text.trim().parse().ok().filter(|port| *port != 0)
}

fn key_file(path: &str, settings: &mut SessionSettings) {
    (settings.key, settings.key_file) = (Some(KeyFrom::File), Some(path.into()));
}

impl Sessions {
    /// Adds what a file holds. Folders with the same name in the same place become one, and a
    /// session that is there already isn't added again.
    pub fn import(&mut self, found: &Self, to: &Destination) -> Added {
        let (folders_before, sessions_before) = (self.folders.len(), self.sessions.len());
        let mut places: HashMap<(Option<String>, String), String> = (self.folders.iter())
            .map(|folder| {
                let place = (folder.parent.clone(), folder.name.clone());
                (place, folder.id.clone())
            })
            .collect();
        let mut put = |folders: &mut Vec<Folder>, folder: Folder| {
            let place = (folder.parent.clone(), folder.name.clone());
            let id = places.entry(place).or_insert_with(|| {
                folders.push(folder.clone());
                folder.id
            });
            id.clone()
        };
        let top = match to {
            // It may have been deleted meanwhile.
            Destination::Folder(id) => id.clone().filter(|id| self.folder(id).is_some()),
            Destination::Named { id, name } => {
                let folder = Folder {
                    id: id.clone(),
                    name: name.clone(),
                    parent: None,
                    ..Folder::default()
                };
                Some(put(&mut self.folders, folder))
            }
        };

        // Where each folder of the file ended up. Outer ones have to come first, and the file can
        // have them in any order.
        let mut ids: HashMap<&str, String> = HashMap::new();
        let mut waiting: Vec<&Folder> = found.folders.iter().collect();
        while !waiting.is_empty() {
            let count = waiting.len();
            waiting.retain(|folder| {
                let parent = match &folder.parent {
                    None => top.clone(),
                    Some(parent) => match ids.get(parent.as_str()) {
                        Some(id) => Some(id.clone()),
                        None => return true,
                    },
                };
                let moved = Folder {
                    parent,
                    ..(*folder).clone()
                };
                ids.insert(&folder.id, put(&mut self.folders, moved));
                false
            });
            if waiting.len() == count {
                break;
            }
        }

        let mut there: HashMap<(Option<String>, String, String), String> = (self.sessions.iter())
            .map(|session| {
                let (name, address) = (session.name.clone(), session.address.clone());
                let place = (session.folder.clone(), name, address);
                (place, session.id.clone())
            })
            .collect();
        // The ones that are here already, by their ID in the file.
        let mut known: HashMap<&str, String> = HashMap::new();
        for session in &found.sessions {
            let folder = match &session.folder {
                Some(folder) => ids.get(folder.as_str()).cloned().or_else(|| top.clone()),
                None => top.clone(),
            };
            let (name, address) = (session.name.clone(), session.address.clone());
            match there.entry((folder.clone(), name, address)) {
                hash_map::Entry::Occupied(here) => {
                    known.insert(&session.id, here.get().clone());
                }
                hash_map::Entry::Vacant(place) => {
                    place.insert(session.id.clone());
                    self.sessions.push(SavedSession {
                        folder,
                        ..session.clone()
                    });
                }
            }
        }
        let new = (self.folders[folders_before..].iter_mut())
            .map(|folder| &mut folder.settings)
            .chain(
                self.sessions[sessions_before..]
                    .iter_mut()
                    .map(|s| &mut s.settings),
            );
        for jump_host in new.filter_map(|settings| settings.jump_host.as_mut()) {
            if let Some(here) = known.get(jump_host.as_str()) {
                jump_host.clone_from(here);
            }
        }
        let sessions = self.sessions.len() - sessions_before;
        Added {
            sessions,
            folders: self.folders.len() - folders_before,
            duplicates: found.sessions.len() - sessions,
        }
    }
}
