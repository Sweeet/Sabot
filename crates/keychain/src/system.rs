//! The keychain of the system we run on.

use std::collections::HashMap;
use std::sync::Arc;

use keyring_core::api::CredentialStoreApi;
use keyring_core::{Entry, Error};

use crate::{Problem, Secret, Store};

const NAME: &str = if cfg!(windows) {
    "Windows Credential Manager"
} else if cfg!(target_os = "macos") {
    "the macOS keychain"
} else {
    "the system keychain"
};

pub(crate) struct System {
    service: String,
    /// `None` until it is needed, and after it could not be reached. It may be started later.
    store: Option<Arc<dyn CredentialStoreApi + Send + Sync>>,
}

impl System {
    pub(crate) fn new(service: &str) -> Self {
        Self {
            service: service.into(),
            store: None,
        }
    }

    fn entry(&mut self, id: &str) -> Result<Entry, Problem> {
        let store = match &self.store {
            Some(store) => store.clone(),
            None => self.store.insert(open().map_err(missing)?).clone(),
        };
        let target = format!("{}/{id}", self.service);
        let mut options = HashMap::new();
        if cfg!(windows) {
            options.insert("target", &*target);
            // Otherwise a company's network can copy it to the user's other computers.
            options.insert("persistence", "Local");
        } else if cfg!(not(target_os = "macos")) {
            options.insert("label", &*target);
        }
        let entry = store.build(&self.service, id, Some(&options));
        entry.map_err(|error| problem("use", error))
    }
}

#[cfg(windows)]
fn open() -> keyring_core::Result<Arc<dyn CredentialStoreApi + Send + Sync>> {
    Ok(windows_native_keyring_store::Store::new()?)
}

#[cfg(target_os = "macos")]
fn open() -> keyring_core::Result<Arc<dyn CredentialStoreApi + Send + Sync>> {
    Ok(apple_native_keyring_store::keychain::Store::new()?)
}

#[cfg(all(unix, not(target_os = "macos")))]
fn open() -> keyring_core::Result<Arc<dyn CredentialStoreApi + Send + Sync>> {
    Ok(zbus_secret_service_keyring_store::Store::new()?)
}

impl Store for System {
    fn read(&mut self, id: &str) -> Result<Option<Secret>, Problem> {
        match self.entry(id)?.get_password() {
            Ok(secret) => Ok(Some(Secret::new(secret))),
            Err(Error::NoEntry) => Ok(None),
            Err(error) => Err(problem("read from", error)),
        }
    }

    fn write(&mut self, id: &str, secret: &Secret) -> Result<(), Problem> {
        let written = self.entry(id)?.set_password(secret);
        written.map_err(|error| problem("save to", error))
    }

    fn delete(&mut self, id: &str) -> Result<(), Problem> {
        match self.entry(id)?.delete_credential() {
            Ok(()) | Err(Error::NoEntry) => Ok(()),
            Err(error) => Err(problem("delete from", error)),
        }
    }
}

fn missing(error: Error) -> Problem {
    Problem::Missing(if cfg!(any(windows, target_os = "macos")) {
        format!("Could not open {NAME}: {}.", plain(&error))
    } else {
        "This desktop has no keychain running, so passwords can't be saved. GNOME Keyring, KWallet \
         and KeePassXC provide one."
            .into()
    })
}

fn problem(what: &str, error: Error) -> Problem {
    match error {
        Error::NoStorageAccess(_) => {
            Problem::Refused(format!("Could not open {NAME}. Is it locked?"))
        }
        Error::TooLong(..) => Problem::Failed(format!("This is too long for {NAME}.")),
        error => Problem::Failed(format!("Could not {what} {NAME}: {}.", plain(&error))),
    }
}

/// Some errors carry the secret, or what is left of it.
fn plain(error: &Error) -> String {
    match error {
        Error::BadEncoding(_) | Error::BadDataFormat(..) => "what it holds is not text".into(),
        Error::PlatformFailure(error) | Error::NoStorageAccess(error) => {
            error.to_string().trim_end_matches('.').to_owned()
        }
        error => error.to_string().trim_end_matches('.').to_owned(),
    }
}
