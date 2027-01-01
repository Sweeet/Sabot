//! Saved credentials, without their secrets. Those are only in the system's keychain.

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use serde::{Deserialize, Serialize};
use toml_edit::DocumentMut;

use crate::folder;
use crate::text_file::{Entry, TextFile, mistake, parse, write_entries};

const NAME: &str = "credentials.toml";

const HEADING: &str = "\
# Names and user names of saved credentials. Their passwords are in the system's keychain, under
# the id, and never here. Add and delete credentials in the app, so that both stay together.
";

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Credential {
    pub id: String,
    pub name: String,
    /// Without one, each session has its own.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub user: Option<String>,
    #[serde(default, skip_serializing_if = "SecretKind::is_usual")]
    pub kind: SecretKind,
    /// Addresses that aren't saved sessions, and that the user has let the password go to.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub allowed: Vec<String>,
}

/// What the secret is for. They are never mixed up, because a passphrase must not reach a device.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SecretKind {
    #[default]
    Password,
    /// Unlocks a key file on this computer.
    Passphrase,
}

impl SecretKind {
    fn is_usual(&self) -> bool {
        *self == Self::default()
    }
}

/// Everything in the file, in its order.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Credentials {
    #[serde(rename = "credential")]
    pub all: Vec<Credential>,
}

impl Credentials {
    pub fn get(&self, id: &str) -> Option<&Credential> {
        self.all.iter().find(|credential| credential.id == id)
    }

    /// Replaces the one with the same ID, or adds a new one.
    pub fn put(&mut self, credential: Credential) {
        match self.all.iter_mut().find(|old| old.id == credential.id) {
            Some(old) => *old = credential,
            None => self.all.push(credential),
        }
    }

    pub fn remove(&mut self, id: &str) {
        self.all.retain(|credential| credential.id != id);
    }

    /// The error is the rest of a sentence, without its period.
    fn check(&self) -> Result<(), String> {
        let mut ids = HashSet::new();
        for Credential { id, name, .. } in &self.all {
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
        Ok(())
    }
}

#[derive(Clone, Debug)]
pub struct CredentialsFile(TextFile);

impl CredentialsFile {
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
    pub fn read(&self) -> Result<Credentials, String> {
        match self.0.text()? {
            Some(text) => read(&text),
            None => Ok(Credentials::default()),
        }
    }

    /// Changes what is in the file now, and returns all of it. Comments and every entry that stays
    /// the same are kept as they are. A file with a mistake in it is left alone.
    pub fn change(&self, change: impl FnOnce(&mut Credentials)) -> Result<Credentials, String> {
        // Two changes at once would each write back what they read.
        static CHANGING: Mutex<()> = Mutex::new(());
        let _one_at_a_time = CHANGING.lock().unwrap_or_else(|error| error.into_inner());

        let text = self.0.text()?;
        let heading = if text.is_none() { HEADING } else { "" };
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
        write_entries(NAME, &mut document, "credential", &old.all, &new.all)?;
        self.0.write(&format!("{heading}{document}"))?;
        Ok(new)
    }
}

fn read(text: &str) -> Result<Credentials, String> {
    let credentials: Credentials = parse(NAME, text)?;
    credentials
        .check()
        .map_err(|error| format!("{NAME}: {error}."))?;
    Ok(credentials)
}

impl Entry for Credential {
    fn id(&self) -> &str {
        &self.id
    }
}
