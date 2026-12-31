//! Logging in with a key, from a file or from an agent.
//!
//! An agent is a program that holds keys and signs with them, so that a passphrase is typed once.

use std::collections::VecDeque;
use std::fs::File;
use std::io::{self, Read as _};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use russh::keys::agent::AgentIdentity;
use russh::keys::agent::client::{AgentClient, AgentStream};
use russh::keys::ssh_key;
use russh::keys::{
    Algorithm, Error, HashAlg, PrivateKey, PrivateKeyWithHashAlg, PublicKey, decode_secret_key,
};
use russh::{AgentAuthError, MethodKind, MethodSet};
use tokio::time::timeout;
use zeroize::Zeroizing;

use super::{
    LOGIN_TIMEOUT, Login, Outcome, Result, TRIES, ended_early, failed, in_time, printable,
    why_it_ended,
};
use crate::dial::log;
use crate::{Answer, CloseReason, KeyInfo, Question};

/// For an agent to say which keys it has. It needs nobody's permission for that.
const AGENT_TIMEOUT: Duration = Duration::from_secs(5);
/// Larger than any key, in bytes.
const MAX_KEY_FILE: u64 = 256 * 1024;

/// The key to log in with. Passwords and the device's own questions come after it.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum LoginKey {
    /// Every key that the agents hold.
    #[default]
    Agent,
    /// An OpenSSH, PPK or PEM file.
    File(PathBuf),
    /// Some devices hang up after a few keys that they don't know.
    None,
}

/// Where a program that holds keys can be reached.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Agent {
    #[cfg(unix)]
    Socket(PathBuf),
    #[cfg(windows)]
    Pipe(String),
    #[cfg(windows)]
    Pageant,
}

type Client = AgentClient<Box<dyn AgentStream + Send + Unpin>>;

impl Agent {
    /// The usual ones. They may not be running.
    #[cfg(unix)]
    pub fn on_this_computer() -> Vec<Self> {
        let socket = std::env::var_os("SSH_AUTH_SOCK").filter(|path| !path.is_empty());
        socket
            .map(|path| Self::Socket(path.into()))
            .into_iter()
            .collect()
    }

    /// The usual ones. They may not be running.
    #[cfg(windows)]
    pub fn on_this_computer() -> Vec<Self> {
        vec![
            Self::Pipe(r"\\.\pipe\openssh-ssh-agent".into()),
            Self::Pageant,
        ]
    }

    fn name(&self) -> &'static str {
        match self {
            #[cfg(unix)]
            Self::Socket(_) => "the SSH agent",
            #[cfg(windows)]
            Self::Pipe(_) => "the OpenSSH agent",
            #[cfg(windows)]
            Self::Pageant => "Pageant",
        }
    }

    async fn connect(&self) -> std::result::Result<Client, Error> {
        Ok(match self {
            #[cfg(unix)]
            Self::Socket(path) => AgentClient::connect_uds(path).await?.dynamic(),
            #[cfg(windows)]
            Self::Pipe(name) => AgentClient::connect_named_pipe(name).await?.dynamic(),
            #[cfg(windows)]
            Self::Pageant => AgentClient::connect(pageant().await?).dynamic(),
        })
    }

    async fn keys(&self) -> std::result::Result<(Client, Vec<AgentIdentity>), String> {
        let keys = async {
            let mut client = self.connect().await?;
            let keys = client.request_identities().await?;
            Ok::<_, Error>((client, keys))
        };
        match timeout(AGENT_TIMEOUT, keys).await {
            Ok(Ok(keys)) => Ok(keys),
            Ok(Err(Error::IO(error)))
                if matches!(
                    error.kind(),
                    io::ErrorKind::NotFound
                        | io::ErrorKind::ConnectionRefused
                        | io::ErrorKind::UnexpectedEof
                ) =>
            {
                Err("it is not running".into())
            }
            Ok(Err(error)) => Err(error.to_string()),
            Err(_) => Err("it does not answer".into()),
        }
    }
}

/// A stream to Pageant, which gets a thread of its own. Older versions are reached with a window
/// message, and that blocks for as long as Pageant asks its user something.
#[cfg(windows)]
async fn pageant() -> io::Result<tokio::io::DuplexStream> {
    let (ours, theirs) = tokio::io::duplex(64 * 1024);
    let (report, opened) = tokio::sync::oneshot::channel();
    let serve = async move {
        let stream = match AgentClient::connect_pageant().await {
            Ok(client) => client.into_inner(),
            Err(error) => {
                let _ = report.send(Err(io::Error::other(error.to_string())));
                return;
            }
        };
        let _ = report.send(Ok(()));
        let (mut requests, mut answers) = tokio::io::split(theirs);
        let (mut from_pageant, mut to_pageant) = tokio::io::split(stream);
        // Whichever side goes first ends the thread.
        tokio::select! {
            _ = tokio::io::copy(&mut requests, &mut to_pageant) => {}
            _ = tokio::io::copy(&mut from_pageant, &mut answers) => {}
        }
    };
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?;
    std::thread::Builder::new()
        .name("pageant".into())
        .spawn(move || runtime.block_on(serve))?;
    opened.await.map_err(io::Error::other)??;
    Ok(ours)
}

#[derive(Debug)]
enum KeyFileError {
    NeedsPassphrase,
    WrongPassphrase,
    /// The end of a sentence that starts with the file's name.
    Unusable(String),
}

fn unusable(why: impl Into<String>) -> KeyFileError {
    KeyFileError::Unusable(why.into())
}

fn read_key(
    path: &Path,
    passphrase: Option<&str>,
) -> std::result::Result<PrivateKey, KeyFileError> {
    let cannot_read = |error: io::Error| unusable(format!("can't be read: {error}"));
    let mut bytes = Zeroizing::new(vec![]);
    let file = File::open(path).map_err(cannot_read)?;
    (file.take(MAX_KEY_FILE))
        .read_to_end(&mut bytes)
        .map_err(cannot_read)?;
    match std::str::from_utf8(&bytes) {
        Ok(text) => parse_key(text, passphrase),
        Err(_) => Err(unusable("is not a private key.")),
    }
}

fn parse_key(
    text: &str,
    passphrase: Option<&str>,
) -> std::result::Result<PrivateKey, KeyFileError> {
    let text = text.trim();
    let public = ["ssh-", "ecdsa-", "sk-", "---- BEGIN SSH2 PUBLIC KEY"];
    if public.iter().any(|start| text.starts_with(start)) {
        return Err(unusable(
            "is the public half of a key. Choose the private one, which usually has the same \
             name without \".pub\".",
        ));
    }
    let pem_lock = text.lines().find_map(|line| line.strip_prefix("DEK-Info:"));
    if let Some(lock) = pem_lock {
        // russh takes any other kind for a damaged key.
        let rsa = text.starts_with("-----BEGIN RSA PRIVATE KEY-----");
        if !rsa || !lock.trim_start().starts_with("AES-128-CBC,") {
            return Err(unusable(
                "is encrypted in an old way that this app can't read. \"ssh-keygen -p -f\" and \
                 the file's name convert it.",
            ));
        }
    }
    let pkcs8_lock = text.starts_with("-----BEGIN ENCRYPTED PRIVATE KEY-----");
    if pkcs8_lock && passphrase.is_none() {
        return Err(KeyFileError::NeedsPassphrase);
    }
    decode_secret_key(text, passphrase).map_err(|error| {
        // The type of a PPK error is private, so only its text tells them apart.
        let ppk = match &error {
            Error::SshKey(ssh_key::Error::Ppk(error)) => error.to_string(),
            _ => String::new(),
        };
        match error {
            Error::KeyIsEncrypted => KeyFileError::NeedsPassphrase,
            _ if ppk == "private key is encrypted" => KeyFileError::NeedsPassphrase,
            _ if ppk == "incorrect MAC" && passphrase.is_some() => KeyFileError::WrongPassphrase,
            Error::SshKey(ssh_key::Error::Crypto) if passphrase.is_some() => {
                KeyFileError::WrongPassphrase
            }
            // These formats have no check of their own, so a wrong passphrase gives nonsense.
            _ if pkcs8_lock || pem_lock.is_some() => KeyFileError::WrongPassphrase,
            Error::CouldNotReadKey => {
                unusable("is not a private key in a format that this app knows.")
            }
            error => unusable(format!("can't be used: {error}")),
        }
    })
}

/// The keys of one login, each tried at most once.
pub(super) struct Keys {
    source: LoginKey,
    places: Vec<Agent>,
    /// Without them, DSA keys and SHA-1 signatures are not used.
    old_algorithms: bool,
    loaded: bool,
    agents: Vec<Client>,
    waiting: VecDeque<Key>,
    refused: usize,
    /// The best RSA signature that the device says it takes. The inner `None` is SHA-1, and the
    /// middle one means that it doesn't say.
    rsa: Option<Option<Option<HashAlg>>>,
    /// Why there is no key that works, for when the device takes nothing else.
    pub trouble: String,
}

struct Key {
    /// In the middle of a sentence.
    name: String,
    public: PublicKey,
    holder: Holder,
}

enum Holder {
    Us(Arc<PrivateKey>),
    /// Its place in [`Keys::agents`].
    Agent(usize),
}

impl Keys {
    pub fn new(source: LoginKey, places: Vec<Agent>, old_algorithms: bool) -> Self {
        Self {
            source,
            places,
            old_algorithms,
            loaded: false,
            agents: vec![],
            waiting: VecDeque::new(),
            refused: 0,
            rsa: None,
            trouble: String::new(),
        }
    }

    /// The name of the chosen file.
    pub fn file(&self) -> Option<String> {
        match &self.source {
            LoginKey::File(path) => Some(file_name(path)),
            LoginKey::Agent | LoginKey::None => None,
        }
    }
}

fn file_name(path: &Path) -> String {
    let name = path.file_name().unwrap_or(path.as_os_str());
    name.to_string_lossy().into()
}

impl Login<'_> {
    /// Tries the keys until one works. `methods` is what the device accepts now.
    pub(super) async fn keys(&mut self, mut methods: MethodSet) -> Result<Outcome> {
        if !self.keys.loaded {
            self.keys.loaded = true;
            match self.keys.source.clone() {
                LoginKey::Agent => self.load_from_agents().await,
                LoginKey::File(path) => self.load_from_file(path).await?,
                LoginKey::None => {
                    self.keys.trouble = "This connection is set to use no key.".into();
                }
            }
        }
        while let Some(key) = self.keys.waiting.pop_front() {
            let signatures = self.signatures(&key.public).await?;
            if signatures.is_empty() {
                let why = format!(
                    "Skipping {}, because it needs old algorithms and they are not allowed",
                    key.name
                );
                self.keys.trouble = format!(
                    "{} needs old algorithms, which are not allowed for this connection.",
                    capitalized(&key.name)
                );
                if matches!(key.holder, Holder::Us(_)) {
                    self.notice = Some(self.keys.trouble.clone());
                }
                log(self.events, why).await;
            }
            for signature in signatures {
                match self.try_key(&key, signature).await? {
                    None => {}
                    Some(Outcome::Refused {
                        methods: now,
                        partial: false,
                    }) => methods = now,
                    Some(done) => return Ok(done),
                }
                if !methods.contains(&MethodKind::PublicKey) {
                    self.keys.waiting.clear();
                    break;
                }
            }
        }
        Ok(Outcome::Refused {
            methods,
            partial: false,
        })
    }

    async fn load_from_agents(&mut self) {
        for place in self.keys.places.clone() {
            let name = place.name();
            let (client, found) = match place.keys().await {
                Ok(found) => found,
                Err(why) => {
                    log(self.events, format!("No keys from {name}: {why}")).await;
                    continue;
                }
            };
            log(
                self.events,
                format!("Keys that {name} holds: {}", found.len()),
            )
            .await;
            let holder = self.keys.agents.len();
            self.keys.agents.push(client);
            for identity in found {
                // An agent lists the plain key beside its certificate.
                let AgentIdentity::PublicKey { key, comment } = identity else {
                    continue;
                };
                let waiting = &mut self.keys.waiting;
                if waiting
                    .iter()
                    .any(|k| k.public.key_data() == key.key_data())
                {
                    continue;
                }
                let info = KeyInfo::new(&key);
                waiting.push_back(Key {
                    name: match printable(&comment).trim() {
                        "" => format!("the agent's key {info}"),
                        comment => format!("the agent's key \"{comment}\", {info}"),
                    },
                    public: key,
                    holder: Holder::Agent(holder),
                });
            }
        }
        self.keys.trouble = if self.keys.agents.is_empty() {
            "No SSH agent is running on this computer. Start one, or choose a key file.".into()
        } else {
            "The SSH agent has no key for it. Add one to the agent, or choose a key file.".into()
        };
    }

    async fn load_from_file(&mut self, path: PathBuf) -> Result<()> {
        let name = file_name(&path);
        let mut passphrase = None;
        let mut tries_left = TRIES;
        let mut wrong = false;
        let why = loop {
            let (file, given) = (path.clone(), passphrase.take());
            // Working out the key of a passphrase takes a good part of a second, on purpose.
            let read = tokio::task::spawn_blocking(move || {
                read_key(&file, given.as_ref().map(crate::Secret::text))
            });
            match read.await.map_err(|error| failed(error.to_string()))? {
                Ok(key) => {
                    self.keys.trouble = format!("It did not accept the key {name}.");
                    self.keys.waiting.push_back(Key {
                        name: format!("the key {name}, {}", KeyInfo::new(key.public_key())),
                        public: key.public_key().clone(),
                        holder: Holder::Us(Arc::new(key)),
                    });
                    return Ok(());
                }
                Err(KeyFileError::Unusable(why)) => break format!("The file {name} {why}"),
                Err(KeyFileError::NeedsPassphrase) => {}
                Err(KeyFileError::WrongPassphrase) => wrong = true,
            }
            if tries_left == 0 {
                break format!("The passphrase of {name} was wrong {TRIES} times.");
            }
            tries_left -= 1;
            let question = Question::Passphrase {
                file: path.clone(),
                wrong,
            };
            passphrase = match self.ask_anything(question).await? {
                Answer::Passphrase(passphrase) => Some(passphrase),
                _ => return Err(CloseReason::Requested),
            };
        };
        log(self.events, why.clone()).await;
        self.notice = Some(why.clone());
        self.keys.trouble = why;
        Ok(())
    }

    /// The ways to sign with a key, best first. Only RSA has more than one.
    async fn signatures(&mut self, key: &PublicKey) -> Result<Vec<Option<HashAlg>>> {
        let old = self.keys.old_algorithms;
        Ok(match key.algorithm() {
            Algorithm::Dsa if !old => vec![],
            Algorithm::Rsa { .. } => match self.best_rsa_signature().await? {
                Some(None) if !old => vec![],
                Some(best) => vec![best],
                // It doesn't say. Newer devices do, so this may be one that only knows SHA-1.
                None if old => vec![Some(HashAlg::Sha256), None],
                None => vec![Some(HashAlg::Sha256)],
            },
            _ => vec![None],
        })
    }

    async fn best_rsa_signature(&mut self) -> Result<Option<Option<HashAlg>>> {
        if let Some(best) = self.keys.rsa {
            return Ok(best);
        }
        // This can wait for a second, in case the device still says it.
        let Ok(best) = self.connection.handle.best_supported_rsa_hash().await else {
            return Err(ended_early(why_it_ended(&mut self.connection.ended).await));
        };
        self.keys.rsa = Some(best);
        Ok(best)
    }

    /// `None` if the agent didn't sign.
    async fn try_key(&mut self, key: &Key, signature: Option<HashAlg>) -> Result<Option<Outcome>> {
        let algorithm = match key.public.algorithm() {
            Algorithm::Rsa { .. } => Algorithm::Rsa { hash: signature },
            other => other,
        };
        log(self.events, format!("Trying {} with {algorithm}", key.name)).await;
        let handle = &mut self.connection.handle;
        // Both first ask whether the device knows the key, and only then sign.
        let reply = match &key.holder {
            Holder::Us(private) => {
                let private = PrivateKeyWithHashAlg::new(private.clone(), signature);
                in_time(handle.authenticate_publickey(&self.user, private)).await
            }
            Holder::Agent(agent) => {
                let agent = &mut self.keys.agents[*agent];
                let public = key.public.clone();
                let reply =
                    handle.authenticate_publickey_with(&self.user, public, signature, agent);
                match timeout(LOGIN_TIMEOUT, reply).await {
                    Ok(Ok(reply)) => Ok(reply),
                    Ok(Err(AgentAuthError::Send(_))) => Err(Some(russh::Error::SendError)),
                    Ok(Err(AgentAuthError::Key(error))) => {
                        self.keys.trouble =
                            "It knows a key that the SSH agent holds, but the agent did not \
                             sign with it."
                                .into();
                        log(self.events, format!("The agent did not sign: {error}")).await;
                        return Ok(None);
                    }
                    Err(_) => Err(None),
                }
            }
        };
        let outcome = match self.check(reply).await {
            // It gave no reason, and there is nothing left to try.
            Ok(Outcome::Refused { methods, .. }) if methods.is_empty() => {
                Err(ended_early(why_it_ended(&mut self.connection.ended).await))
            }
            outcome => outcome,
        };
        let outcome = match outcome {
            Err(CloseReason::Failed(why)) if self.keys.refused > 0 => {
                return Err(failed(format!(
                    "{why} It had refused {} already, and some devices hang up after a few. \
                     Choose the right key file for this connection, or no key.",
                    match self.keys.refused {
                        1 => "a key".into(),
                        count => format!("{count} keys"),
                    }
                )));
            }
            outcome => outcome?,
        };
        if matches!(outcome, Outcome::Refused { partial: false, .. }) {
            self.keys.refused += 1;
            log(self.events, "The device refused the key".into()).await;
            if let Some(file) = self.keys.file() {
                self.notice = Some(format!("The device did not accept the key {file}."));
            }
        }
        Ok(Some(outcome))
    }
}

fn capitalized(text: &str) -> String {
    let mut chars = text.chars();
    chars.next().map_or(String::new(), |first| {
        first.to_uppercase().chain(chars).collect()
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const PASSPHRASE: &str = "only for tests";

    fn test_key(name: &str) -> PathBuf {
        let folder = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/keys");
        folder.join(name)
    }

    fn why(name: &str) -> String {
        match read_key(&test_key(name), None) {
            Err(KeyFileError::Unusable(why)) => why,
            other => panic!("{name}: {other:?}"),
        }
    }

    #[test]
    fn keys_open_only_with_the_right_passphrase() {
        for name in [
            "openssh_ed25519",
            "ed25519_v3.ppk",
            "rsa_v2.ppk",
            "pem_rsa",
            "pkcs8_rsa",
        ] {
            let file = test_key(name);
            let without = read_key(&file, None);
            assert!(
                matches!(without, Err(KeyFileError::NeedsPassphrase)),
                "{name}: {without:?}"
            );
            let wrong = read_key(&file, Some("wrong"));
            assert!(
                matches!(wrong, Err(KeyFileError::WrongPassphrase)),
                "{name}: {wrong:?}"
            );
            let key = read_key(&file, Some(PASSPHRASE)).unwrap();
            assert!(!key.is_encrypted(), "{name}");
        }
    }

    #[test]
    fn one_key_is_the_same_in_every_format() {
        let same = |a: &str, b: &str, passphrase: Option<&str>| {
            let [a, b] = [a, b].map(|name| read_key(&test_key(name), passphrase).unwrap());
            assert_eq!(a.key_data(), b.key_data());
        };
        same(
            "openssh_rsa_no_passphrase",
            "rsa_v3_no_passphrase.ppk",
            None,
        );
        same("openssh_ed25519", "ed25519_v3.ppk", Some(PASSPHRASE));
    }

    #[test]
    fn a_file_that_is_no_use_says_why() {
        assert!(why("openssh_ed25519.pub").contains("public half"));
        assert!(why("pem_ecdsa").contains("ssh-keygen -p"));
        assert!(why("README.md").contains("not a private key"));
        assert!(why("missing").contains("can't be read"));
    }

    #[test]
    fn a_damaged_file_is_not_a_wrong_passphrase() {
        let text = std::fs::read_to_string(test_key("rsa_v3_no_passphrase.ppk")).unwrap();
        let damaged = text.replace("Comment: test", "Comment: best");
        let result = parse_key(&damaged, None);
        assert!(
            matches!(result, Err(KeyFileError::Unusable(_))),
            "{result:?}"
        );
    }
}
