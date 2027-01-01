//! What a connection can ask while it logs in.

use std::fmt;
use std::path::PathBuf;

use zeroize::Zeroizing;

use crate::{KeyInfo, OldAlgorithm};

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Question {
    /// The device has no saved key. Nothing is sent to it before the answer.
    NewHostKey {
        device: String,
        key: KeyInfo,
    },
    Login(LoginPrompts),
    /// A key file is encrypted. This comes from the app, never from the device, and the answer
    /// isn't sent to it.
    Passphrase {
        file: PathBuf,
        /// The last answer was not the right one.
        wrong: bool,
    },
    /// The device can't connect without these, and the connection doesn't allow them. Refuse by
    /// closing the session.
    AllowOldAlgorithms {
        device: String,
        needed: Vec<OldAlgorithm>,
    },
    /// The logon steps need this. It comes from the app, after the device is ready.
    Logon(LogonValue),
}

/// A user name or password that logon steps send.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct LogonValue {
    /// The caller's own name for what is asked. The same one is only asked once.
    pub id: String,
    /// What to call it.
    pub text: String,
    /// Whether it is a password, which is never shown or logged.
    pub hidden: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct LoginPrompts {
    /// Who logs in where, for example `admin@192.0.2.1`.
    pub device: String,
    /// What we have to say about it, such as that the last try failed.
    pub notice: Option<String>,
    /// The device's own words. They can be empty.
    pub instructions: String,
    pub prompts: Vec<Prompt>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Prompt {
    pub text: String,
    /// Whether the answer may be shown while it is typed.
    pub echo: bool,
}

/// To refuse to answer, close the session.
#[derive(Clone, Debug)]
pub enum Answer {
    /// For [`Question::NewHostKey`]. Without `save`, the next connection asks again.
    TrustKey { save: bool },
    /// For [`Question::Login`], with one text for each prompt, and for [`Question::Logon`].
    Login(Vec<Secret>),
    /// For [`Question::Passphrase`].
    Passphrase(Secret),
    /// For [`Question::AllowOldAlgorithms`]. The session connects again with all old algorithms
    /// allowed. It doesn't change the settings of the next connection.
    AllowOldAlgorithms,
}

impl Question {
    pub fn accepts(&self, answer: &Answer) -> bool {
        match (self, answer) {
            (Self::NewHostKey { .. }, Answer::TrustKey { .. }) => true,
            (Self::Login(login), Answer::Login(texts)) => login.prompts.len() == texts.len(),
            (Self::Logon(_), Answer::Login(texts)) => texts.len() == 1,
            (Self::Passphrase { .. }, Answer::Passphrase(_)) => true,
            (Self::AllowOldAlgorithms { .. }, Answer::AllowOldAlgorithms) => true,
            _ => false,
        }
    }
}

/// Text that may be a password. It is wiped from memory when dropped, and never printed.
#[derive(Clone, PartialEq, Eq)]
pub struct Secret(Zeroizing<String>);

impl Secret {
    /// Only for sending it or hiding it. Never print or save it.
    pub fn text(&self) -> &str {
        &self.0
    }
}

impl From<String> for Secret {
    fn from(text: String) -> Self {
        Self(Zeroizing::new(text))
    }
}

impl From<Zeroizing<String>> for Secret {
    fn from(text: Zeroizing<String>) -> Self {
        Self(text)
    }
}

impl From<&str> for Secret {
    fn from(text: &str) -> Self {
        text.to_owned().into()
    }
}

impl fmt::Debug for Secret {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Secret")
    }
}
