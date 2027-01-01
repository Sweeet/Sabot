//! The user's saved credentials while the app runs, and typed passwords that are kept until it
//! closes. Nothing here waits for the disk or the keychain on the UI thread.

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::Arc;

use engine::{Question, Secret};
use gpui::{App, AsyncApp, BorrowAppContext as _, Global, SharedString, Task};
use keychain::{Keychain, Problem};
use settings::{Credential, Credentials, CredentialsFile, SecretKind};

/// What the secrets are listed under in the keychain.
const SERVICE: &str = "Sabot";

/// A question that a saved secret can answer.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum Asked {
    Password {
        /// With its user, such as `admin@192.0.2.1`.
        device: String,
    },
    Passphrase {
        file: PathBuf,
    },
    /// A password for the logon steps, by the ID that they give it.
    Logon {
        value: String,
    },
}

/// Words in questions for something that is different every time.
const CODES: [&str; 5] = ["code", "token", "otp", "one-time", "new "];

impl Asked {
    /// `None` for everything else, such as a code from a phone or several questions at once.
    pub fn of(question: &Question) -> Option<Self> {
        match question {
            Question::Login(login) => {
                let [prompt] = &login.prompts[..] else {
                    return None;
                };
                let text = prompt.text.to_lowercase();
                let other = CODES.iter().any(|word| text.contains(word));
                (!prompt.echo && !other).then(|| Self::Password {
                    device: login.device.clone(),
                })
            }
            Question::Passphrase { file, .. } => Some(Self::Passphrase { file: file.clone() }),
            // A user name that nobody knows is different for everyone who uses the device.
            Question::Logon(value) => value.hidden.then(|| Self::Logon {
                value: value.id.clone(),
            }),
            Question::NewHostKey { .. } | Question::AllowOldAlgorithms { .. } => None,
        }
    }

    pub fn kind(&self) -> SecretKind {
        match self {
            Self::Password { .. } | Self::Logon { .. } => SecretKind::Password,
            Self::Passphrase { .. } => SecretKind::Passphrase,
        }
    }
}

pub struct Logins {
    /// `None` in tests, and when the system doesn't say where settings go.
    file: Option<CredentialsFile>,
    credentials: Arc<Credentials>,
    keychain: Keychain,
    problem: Option<SharedString>,
    /// Typed by the user, and accepted.
    kept: HashMap<Asked, Secret>,
    /// Credentials by their ID, and what they didn't work for. They aren't sent there again by
    /// themselves, because that can lock an account.
    refused: HashSet<(String, Asked)>,
    /// Like [`Credential::allowed`], from before it is in the file.
    allowed: HashSet<(String, String)>,
    /// How many changes there have been, to notice one that came while the file was read.
    changes: u64,
}

impl Global for Logins {}

impl Logins {
    fn new(file: Option<CredentialsFile>, keychain: Keychain) -> Self {
        Self {
            file,
            credentials: Arc::default(),
            keychain,
            problem: None,
            kept: HashMap::new(),
            refused: HashSet::new(),
            allowed: HashSet::new(),
            changes: 0,
        }
    }

    pub fn credentials(&self) -> &Arc<Credentials> {
        &self.credentials
    }

    pub fn keychain(&self) -> &Keychain {
        &self.keychain
    }

    pub fn problem(&self) -> Option<&SharedString> {
        self.problem.as_ref()
    }

    pub fn kept(&self, asked: &Asked) -> Option<&Secret> {
        self.kept.get(asked)
    }

    pub fn was_refused(&self, credential: &str, asked: &Asked) -> bool {
        self.refused.contains(&(credential.into(), asked.clone()))
    }

    /// Whether a saved password may go to an address that isn't a saved session.
    pub fn is_allowed(&self, credential: &str, address: &str) -> bool {
        let saved = self.credentials.get(credential);
        saved.is_some_and(|saved| saved.allowed.iter().any(|allowed| allowed == address))
            || (self.allowed).contains(&(credential.into(), address.into()))
    }
}

/// Reads the list. Wait for this before opening a window, so that the first session can log in.
pub async fn load(cx: &mut AsyncApp) {
    let file = CredentialsFile::find();
    let reading = file.clone();
    let read = async move { reading.map_or(Ok(Credentials::default()), |file| file.read()) };
    let read = cx.background_executor().spawn(read).await;
    let mut logins = Logins::new(file, Keychain::system(SERVICE));
    match read {
        Ok(credentials) => logins.credentials = Arc::new(credentials),
        Err(mistake) => logins.problem = Some(not_read(&mistake)),
    }
    cx.update(|cx| cx.set_global(logins));
}

fn not_read(mistake: &str) -> SharedString {
    format!("{mistake} Until this is fixed, no change to credentials is saved.").into()
}

/// Looks for changes that were made in an editor.
pub fn reload(cx: &App) {
    let logins = cx.global::<Logins>();
    let Some(file) = logins.file.clone() else {
        return;
    };
    let changes = logins.changes;
    cx.spawn(async move |cx| {
        let reading = async move { file.read() };
        let read = cx.background_executor().spawn(reading).await;
        cx.update(|cx| {
            let logins = cx.global::<Logins>();
            // What was read can be older than what the user just did here.
            if logins.changes != changes {
                return;
            }
            let (credentials, problem) = match read {
                Ok(credentials) => (Arc::new(credentials), None),
                Err(mistake) => (logins.credentials.clone(), Some(not_read(&mistake))),
            };
            if credentials != logins.credentials || problem != logins.problem {
                cx.update_global(|logins: &mut Logins, _| {
                    logins.credentials = credentials;
                    logins.problem = problem;
                });
            }
        });
    })
    .detach();
}

/// Keeps a new or changed credential. Without a secret, the one in the keychain stays. The error is
/// a sentence for the user, and then nothing has changed.
pub fn save(
    credential: Credential,
    secret: Option<keychain::Secret>,
    cx: &App,
) -> Task<Result<(), String>> {
    let logins = cx.global::<Logins>();
    let keychain = logins.keychain.clone();
    let is_new = logins.credentials.get(&credential.id).is_none();
    cx.spawn(async move |cx| {
        let id = credential.id.clone();
        if let Some(secret) = secret {
            let written = keychain.write(&id, secret).await;
            written.map_err(|problem| problem.to_string())?;
        }
        let put = move |all: &mut Credentials| {
            let old = all.get(&credential.id);
            let allowed = old.map_or(vec![], |old| old.allowed.clone());
            all.put(Credential {
                allowed,
                ..credential
            });
        };
        let changed = change(put, cx).await;
        if changed.is_err() && is_new {
            // Nobody would find it there. If this fails too, the first error says more.
            let _ = keychain.delete(&id).await;
        }
        changed?;
        cx.update(|cx| {
            cx.update_global(|logins: &mut Logins, _| {
                logins.refused.retain(|(refused, _)| *refused != id);
            });
        });
        Ok(())
    })
}

/// Deletes a credential and its secret.
pub fn delete(id: String, cx: &App) -> Task<Result<(), String>> {
    let keychain = cx.global::<Logins>().keychain.clone();
    cx.spawn(async move |cx| {
        match keychain.delete(&id).await {
            // Without a keychain there is no secret to leave behind.
            Ok(()) | Err(Problem::Missing(_)) => {}
            Err(problem) => return Err(problem.to_string()),
        }
        change(move |all| all.remove(&id), cx).await
    })
}

/// Changes the file, and then the list here.
async fn change(
    change: impl FnOnce(&mut Credentials) + Send + 'static,
    cx: &mut AsyncApp,
) -> Result<(), String> {
    let file = cx.update(|cx| {
        cx.update_global(|logins: &mut Logins, _| {
            logins.changes += 1;
            logins.file.clone()
        })
    });
    let new = match file {
        Some(file) => {
            let writing = async move { file.change(change) };
            cx.background_executor().spawn(writing).await?
        }
        None => cx.update(|cx| {
            let mut all = Credentials::clone(&cx.global::<Logins>().credentials);
            change(&mut all);
            all
        }),
    };
    cx.update(|cx| {
        cx.update_global(|logins: &mut Logins, _| {
            logins.changes += 1;
            logins.credentials = Arc::new(new);
        });
    });
    Ok(())
}

/// Keeps what the user typed until the app closes.
pub fn keep(typed: impl IntoIterator<Item = (Asked, Secret)>, cx: &mut App) {
    cx.update_global(|logins: &mut Logins, _| logins.kept.extend(typed));
}

pub fn forget(asked: &Asked, cx: &mut App) {
    cx.update_global(|logins: &mut Logins, _| logins.kept.remove(asked));
}

/// Remembers that a saved password may go to an address, also for the next start.
pub fn allow(credential: String, address: String, cx: &mut App) {
    cx.update_global(|logins: &mut Logins, _| {
        (logins.allowed).insert((credential.clone(), address.clone()));
    });
    let add = move |all: &mut Credentials| {
        if let Some(mut saved) = all.get(&credential).cloned()
            && !saved.allowed.contains(&address)
        {
            saved.allowed.push(address);
            all.put(saved);
        }
    };
    cx.spawn(async move |cx| {
        // If it can't be written, the user is only asked again after the next start.
        let _ = change(add, cx).await;
    })
    .detach();
}

/// Remembers that a credential didn't work.
pub fn refuse(credential: String, asked: Asked, cx: &mut App) {
    cx.update_global(|logins: &mut Logins, _| logins.refused.insert((credential, asked)));
}

pub fn dismiss_problem(cx: &mut App) {
    cx.update_global(|logins: &mut Logins, _| logins.problem = None);
}

/// The file, to open it in an editor.
pub fn path(cx: &App) -> Option<PathBuf> {
    Some(cx.global::<Logins>().file.as_ref()?.path().into())
}

/// Starts without any, and with a keychain in memory.
#[cfg(test)]
pub fn set_fake(file: Option<CredentialsFile>, cx: &mut App) -> keychain::Fake {
    let fake = keychain::Fake::default();
    cx.set_global(Logins::new(file, Keychain::new(fake.clone())));
    fake
}

#[cfg(test)]
mod tests {
    use std::cell::Cell;
    use std::fs;
    use std::rc::Rc;
    use std::time::{Duration, Instant};

    use engine::{LoginPrompts, Prompt};
    use gpui::TestAppContext;

    use super::*;

    fn login(prompts: &[(&str, bool)]) -> Question {
        let prompts = prompts.iter().map(|(text, echo)| Prompt {
            text: (*text).into(),
            echo: *echo,
        });
        Question::Login(LoginPrompts {
            device: "admin@192.0.2.1".into(),
            prompts: prompts.collect(),
            ..LoginPrompts::default()
        })
    }

    #[test]
    fn only_a_hidden_question_for_a_password_gets_one() {
        let password = Some(Asked::Password {
            device: "admin@192.0.2.1".into(),
        });
        for text in ["Password", "Password:", "admin's password:", ""] {
            assert_eq!(Asked::of(&login(&[(text, false)])), password, "{text}");
        }
        for prompts in [
            &[("Password:", true)][..],
            &[("User name", true)],
            &[("Verification code:", false)],
            &[("PASSCODE:", false)],
            &[("New password:", false)],
            &[("Password:", false), ("Code:", true)],
            &[],
        ] {
            assert_eq!(Asked::of(&login(prompts)), None, "{prompts:?}");
        }
    }

    /// The keychain answers from a thread of its own.
    fn finish<T: 'static>(task: Task<T>, cx: &mut TestAppContext) -> T {
        cx.executor().allow_parking();
        let result = Rc::new(Cell::new(None));
        let sender = result.clone();
        cx.update(|cx| {
            cx.spawn(async move |_| sender.set(Some(task.await)))
                .detach()
        });
        let started = Instant::now();
        loop {
            cx.run_until_parked();
            if let Some(result) = result.take() {
                return result;
            }
            assert!(started.elapsed() < Duration::from_secs(20), "no answer");
            std::thread::sleep(Duration::from_millis(2));
        }
    }

    #[gpui::test]
    fn the_file_never_holds_a_secret(cx: &mut TestAppContext) {
        let folder = tempfile::tempdir().unwrap();
        let file = CredentialsFile::at(folder.path().join("credentials.toml"));
        let keychain = cx.update(|cx| set_fake(Some(file.clone()), cx));
        let lab = Credential {
            id: "a".into(),
            name: "Lab".into(),
            user: Some("admin".into()),
            ..Credential::default()
        };
        let secret = |text: &str| Some(keychain::Secret::new(text.into()));
        let saving = cx.update(|cx| save(lab.clone(), secret("s3cret"), cx));
        finish(saving, cx).unwrap();
        assert_eq!(keychain.secret("a").as_deref(), Some("s3cret"));
        assert_eq!(file.read().unwrap().all, std::slice::from_ref(&lab));
        for entry in fs::read_dir(folder.path()).unwrap() {
            let text = fs::read_to_string(entry.unwrap().path()).unwrap();
            assert!(!text.contains("s3cret"), "{text}");
        }

        // Renamed, without typing the password again.
        let renamed = Credential {
            name: "Lab 2".into(),
            ..lab.clone()
        };
        let saving = cx.update(|cx| save(renamed.clone(), None, cx));
        finish(saving, cx).unwrap();
        assert_eq!(keychain.secret("a").as_deref(), Some("s3cret"));
        cx.read_global(|logins: &Logins, _| {
            assert_eq!(logins.credentials().get("a"), Some(&renamed));
        });

        // A locked keychain changes nothing.
        keychain.set_problem(Some(Problem::Refused("Locked.".into())));
        let other = Credential {
            id: "b".into(),
            ..lab.clone()
        };
        let saving = cx.update(|cx| save(other.clone(), secret("x"), cx));
        assert_eq!(finish(saving, cx), Err("Locked.".into()));
        let deleting = cx.update(|cx| delete("a".into(), cx));
        assert_eq!(finish(deleting, cx), Err("Locked.".into()));
        assert_eq!(file.read().unwrap().all, [renamed]);
        // Without any keychain, the entry can still go.
        keychain.set_problem(Some(Problem::Missing("None.".into())));
        let deleting = cx.update(|cx| delete("a".into(), cx));
        finish(deleting, cx).unwrap();
        assert!(file.read().unwrap().all.is_empty());

        // If the list can't be saved, the keychain isn't left with a secret that nobody sees.
        keychain.set_problem(None);
        fs::write(file.path(), "oops").unwrap();
        let count = keychain.len();
        let saving = cx.update(|cx| save(other, secret("x"), cx));
        assert!(finish(saving, cx).is_err());
        assert_eq!(keychain.len(), count);
    }
}
