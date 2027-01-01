//! What a tab is opened with.

use engine::{IdleText, LocalShell, ShellNamed};
use settings::{Credentials, SavedSession, SavedTab, SessionSettings, Sessions};

use crate::connection::{AddressParts, Connection, Settings};

#[derive(Clone, Debug)]
pub struct Opening {
    pub connection: Connection,
    pub idle_text: Option<IdleText>,
    /// Everything that is set for it: by itself and its folders, or by a template.
    pub settings: SessionSettings,
    pub saved: Option<SavedSession>,
    /// Nobody has chosen the saved login for this address yet, so the user says whether it may go
    /// there.
    pub asks_first: bool,
    /// Don't connect until the user says so.
    pub waits: bool,
}

impl Opening {
    /// Without any settings of its own, such as a local shell.
    pub fn plain(connection: Connection, idle_text: Option<IdleText>) -> Self {
        Self {
            connection,
            idle_text,
            settings: SessionSettings::default(),
            saved: None,
            asks_first: false,
            waits: false,
        }
    }

    pub fn saved(session: &SavedSession, all: &Sessions) -> Result<Self, String> {
        let (connection, idle_text) = Connection::from_saved(session, all)?;
        Ok(Self {
            connection,
            idle_text,
            settings: all.settings_of(session),
            saved: Some(session.clone()),
            asks_first: false,
            waits: false,
        })
    }

    /// A device that isn't saved, with the settings of a template. The user and port in the address
    /// win.
    pub fn unsaved(
        mut settings: SessionSettings,
        address: &str,
        all: &Sessions,
        credentials: &Credentials,
    ) -> Result<Self, String> {
        let parts = AddressParts::new(Settings::from(&settings).protocol, address)?;
        if parts.user.is_some() {
            log_in_as(&mut settings, parts.user, credentials);
        }
        // For a session that is saved with them.
        settings.port = parts.port.or(settings.port);
        let chosen = Settings::from(&settings);
        let mut connection = chosen.connect_to(address)?;
        let jump_host = settings.jump_host.as_deref().filter(|id| !id.is_empty());
        if let Some(jump_host) = jump_host {
            connection.go_through(jump_host, all)?;
        }
        Ok(Self {
            connection,
            idle_text: chosen.idle_text,
            settings,
            saved: None,
            asks_first: true,
            waits: false,
        })
    }
}

impl Opening {
    /// A tab that was open before.
    pub fn again(
        tab: &SavedTab,
        all: &Sessions,
        credentials: &Credentials,
    ) -> Result<Self, String> {
        let opening = if let Some(id) = &tab.session {
            let session = all.session(id).ok_or("The session was deleted.")?;
            Self::saved(session, all)?
        } else if let Some(address) = &tab.address {
            Self::unsaved(tab.settings.clone(), address, all, credentials)?
        } else if let Some(name) = &tab.shell {
            Self::plain(Connection::ShellNamed(ShellNamed(name.clone())), None)
        } else {
            let mut program = tab.program.iter().cloned();
            let shell = LocalShell {
                program: program.next(),
                args: program.collect(),
                login: false,
            };
            Self::plain(Connection::LocalShell(shell), None)
        };
        Ok(Self {
            waits: tab.waits,
            ..opening
        })
    }
}

/// Takes another user name, or none to be asked. A saved login that belongs to someone else isn't
/// used then.
pub fn log_in_as(settings: &mut SessionSettings, user: Option<String>, credentials: &Credentials) {
    let saved = (settings.credential.as_deref()).and_then(|id| credentials.get(id));
    let belongs_to = saved.and_then(|credential| credential.user.as_ref());
    if belongs_to.is_some() && belongs_to != user.as_ref() {
        // Not just nothing, which would take the folder's in a saved session.
        settings.credential = Some(String::new());
    }
    settings.user = user;
}

#[cfg(test)]
mod tests {
    use settings::{Credential, Protocol};

    use super::*;

    #[test]
    fn a_template_is_used_for_any_address() {
        let credentials = Credentials {
            all: vec![Credential {
                id: "lab".into(),
                name: "Lab".into(),
                user: Some("noc".into()),
                ..Credential::default()
            }],
        };
        let template = SessionSettings {
            port: Some(3083),
            credential: Some("lab".into()),
            ..SessionSettings::default()
        };
        let open = |template: &SessionSettings, address: &str| {
            let all = Sessions::default();
            Opening::unsaved(template.clone(), address, &all, &credentials).unwrap()
        };
        let address = |opening: &Opening| opening.connection.address().unwrap();

        let plain = open(&template, "192.0.2.1");
        assert_eq!(address(&plain), "192.0.2.1:3083");
        assert_eq!(plain.connection.credential(), Some("lab"));
        // The password belongs to somebody else.
        let other = open(&template, "admin@192.0.2.1:22022");
        assert_eq!(address(&other), "admin@192.0.2.1:22022");
        assert_eq!(other.connection.credential(), None);
        assert_eq!(other.settings.user.as_deref(), Some("admin"));
        assert_eq!(other.settings.port, Some(22022));
        let same = open(&template, "noc@192.0.2.1");
        assert_eq!(same.connection.credential(), Some("lab"));

        let gone = SessionSettings {
            protocol: Some(Protocol::Telnet),
            jump_host: Some("gone".into()),
            ..SessionSettings::default()
        };
        let all = Sessions::default();
        assert!(Opening::unsaved(gone, "192.0.2.1", &all, &credentials).is_err());
    }
}
