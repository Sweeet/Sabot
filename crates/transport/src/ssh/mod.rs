//! SSH, with russh.
//!
//! russh runs each connection as its own task. [`Client`] is what it calls, and the functions
//! here follow one connection from the first address to the end of the shell.

mod algorithms;
mod files;
mod forward;
mod jump;
mod keys;
mod overheard;
mod tied;

use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use russh::client::{
    AuthResult, ChannelOpenHandle, Config, DisconnectReason, GexParams, Handle, Handler,
    KeyboardInteractiveAuthResponse, Msg,
};
use russh::keys::{PublicKey, PublicKeyOrCertificate};
use russh::{Channel, ChannelMsg, Disconnect, MethodKind, MethodSet, Preferred};
use tokio::sync::{mpsc, oneshot, watch};
use tokio::time::timeout;

use crate::dial::{self, log};
use crate::known_hosts::{SavedKeys, Verdict};
use crate::stream::Stream;
use crate::{
    Answer, CloseReason, Event, Input, KeyInfo, KnownHosts, Link, LoginPrompts, MAX_OUTPUT, Prompt,
    Question, Secret, SshAddress, TerminalName, Transport, WindowSize, runtime,
};
use algorithms::{Missing, Offer, Remedy};
use forward::{DevicePorts, Forwards};
use keys::Keys;
use overheard::Overheard;
use tied::Tied;

pub use algorithms::{AlgorithmKind, AlgorithmLists, OldAlgorithm, SshSettings};
pub use files::{
    Access, Entry, Existing, FileError, Files, Kind, Progress, RemoteItem, RemotePath, Summary,
    Transfer, TransferState, shown,
};
pub use forward::{
    Forward, ForwardFrom, ForwardProgress, ForwardReports, ForwardState, ForwardTarget, Forwarder,
    InvalidForwardTarget,
};
pub use jump::JumpHost;
pub(crate) use jump::{Hop, open as open_jump_host};
pub use keys::{Agent, LoginKey};

/// From the first byte to the device's key. Old devices can take many seconds to work it out.
const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(60);
/// The wait for a yes or no to a login. The device may be asking a server or a phone first.
const LOGIN_TIMEOUT: Duration = Duration::from_secs(120);
/// How long closing may take before we just hang up.
const GOODBYE_TIMEOUT: Duration = Duration::from_secs(1);
/// Tries for each login method, as in OpenSSH.
const TRIES: u32 = 3;
/// Rounds of questions in one login. Stops a broken device from asking forever.
const MAX_ROUNDS: u32 = 30;
/// The smallest group that russh takes in a group exchange, in bits.
const MIN_GROUP: usize = 2048;
/// The smallest RSA key that russh's crypto library can check, in bits.
const MIN_RSA_KEY: usize = 1024;
/// The most algorithms that a message names.
const MAX_NAMED: usize = 4;

/// A login to a device over SSH.
#[derive(Clone, Debug)]
pub struct Ssh {
    pub address: SshAddress,
    pub known_hosts: KnownHosts,
    pub settings: SshSettings,
    /// Asked for keys if the settings say so.
    pub agents: Vec<Agent>,
    pub terminal: TerminalName,
    /// Start no shell, for a session that is only used for its files.
    pub files_only: bool,
    /// Connect through this one.
    pub jump: Option<Arc<JumpHost>>,
}

impl Transport for Ssh {
    fn start(self: Box<Self>, link: Link) {
        let runtime = match runtime::handle() {
            Ok(runtime) => runtime,
            Err(error) => {
                // The queue is still empty, so there is room.
                let failed = CloseReason::Failed(error.to_string());
                let _ = link.events.try_send(Event::Closed(failed));
                return;
            }
        };
        runtime.spawn(async move {
            let events = link.events.clone();
            let reason = match self.run(link).await {
                Ok(reason) | Err(reason) => reason,
            };
            if let Some(why) = why_for_log(&reason) {
                log(&events, why).await;
            }
            // This fails when the session closed first and nobody is listening.
            let _ = events.send(Event::Closed(reason)).await;
        });
    }
}

type Result<T> = std::result::Result<T, CloseReason>;

fn failed(why: impl Into<String>) -> CloseReason {
    CloseReason::Failed(why.into())
}

/// For what may work later.
fn lost(why: impl Into<String>) -> CloseReason {
    CloseReason::Lost(why.into())
}

/// For a failure that no login has been part of, or that came after it worked.
fn may_work_later(reason: CloseReason) -> CloseReason {
    match reason {
        CloseReason::Failed(why) => CloseReason::Lost(why),
        reason => reason,
    }
}

impl Ssh {
    async fn run(self, link: Link) -> Result<CloseReason> {
        let Link {
            events,
            input,
            size,
        } = link;
        let mut closing = size.clone();
        let mut hop = None;
        let logging_in = async {
            if let Some(jump) = &self.jump {
                hop = Some(jump::open(jump, &events).await?);
            }
            self.log_in(hop.as_ref(), &events).await
        };
        let connection = tokio::select! {
            connection = logging_in => connection,
            () = session_closed(&mut closing) => return Ok(CloseReason::Requested),
        };
        let reason = match connection {
            Ok(connection) => {
                let terminal = (!self.files_only).then_some(&*self.terminal.0);
                run(connection, terminal, events, input, size).await
            }
            Err(reason) => Err(reason),
        };
        explain_lost_jump(hop.as_deref(), reason)
    }

    async fn log_in(
        &self,
        hop: Option<&Arc<Hop>>,
        events: &mpsc::Sender<Event>,
    ) -> Result<Connection> {
        if let Some(name) = algorithms::unknown_name(&self.settings.algorithms) {
            return Err(failed(format!(
                "This app has no algorithm called {name}\nCorrect it in this connection's \
                 settings."
            )));
        }
        let saved = self.load_known_hosts().await?;
        let (host, port) = (&self.address.host, self.address.port);
        let mut settings = self.settings.clone();
        let mut group_exchange = true;
        // Every new try allows old algorithms or gives up group exchange, so there are at most
        // three.
        let mut connection = loop {
            let stream = match hop {
                Some(hop) => hop.reach(host, port, events).await?,
                None => {
                    let direct = dial::connect(host, port, events).await;
                    Stream::Direct(direct.map_err(lost)?)
                }
            };
            let offer = algorithms::offered(&settings, group_exchange, saved.algorithms());
            let (why, heard) = match self
                .shake_hands(stream, offer, saved.clone(), events)
                .await?
            {
                Ok(connection) => break connection,
                Err(refused) => refused,
            };
            let Some(theirs) = &heard.theirs else {
                return Err(why);
            };
            let group_exchange_failed = heard.uses_group_exchange() && heard.key.is_none();
            if group_exchange_failed {
                group_exchange = false;
            } else if !matches!(heard.outcome, Some(Err(_))) {
                return Err(why);
            }
            match algorithms::remedy(&settings, group_exchange, theirs) {
                Remedy::NotNeeded if group_exchange_failed => {
                    let again = "Group exchange failed. Connecting again without it";
                    log(events, again.into()).await;
                }
                Remedy::AllowOld(needed) => {
                    self.ask_for_old_algorithms(needed, events).await?;
                    settings.old_algorithms = true;
                }
                // Without group exchange nothing is left, so its own failure is what matters.
                _ if group_exchange_failed => return Err(why),
                Remedy::NotNeeded => return Err(why),
                Remedy::ChangeLists(missing) => {
                    return Err(failed(format!(
                        "This connection's settings leave out the {} that the device needs\n\
                         Add one of these to them: {}.",
                        kinds(&missing, " and "),
                        offers(&missing)
                    )));
                }
                Remedy::None(missing) => return Err(failed(nothing_in_common(&missing))),
            }
        };
        self.authenticate(&mut connection, settings.old_algorithms, events)
            .await?;
        Ok(connection)
    }

    async fn ask_for_old_algorithms(
        &self,
        needed: Vec<OldAlgorithm>,
        events: &mpsc::Sender<Event>,
    ) -> Result<()> {
        let names: Vec<&str> = needed.iter().map(|old| &*old.name).collect();
        let names = names.join(", ");
        log(events, format!("The device needs old algorithms: {names}")).await;
        let question = Question::AllowOldAlgorithms {
            device: without_user(&self.address),
            needed,
        };
        match ask(events, question).await? {
            Answer::AllowOldAlgorithms => {
                log(events, "Old algorithms were allowed".into()).await;
                Ok(())
            }
            _ => Err(CloseReason::Requested),
        }
    }

    async fn load_known_hosts(&self) -> Result<SavedKeys> {
        let (hosts, address) = (self.known_hosts.clone(), self.address.clone());
        tokio::task::spawn_blocking(move || hosts.load(&address))
            .await
            .map_err(|error| failed(error.to_string()))?
            .map_err(failed)
    }

    /// The inner error is for a device that may still let us in with other algorithms. It comes
    /// with what the device said.
    async fn shake_hands(
        &self,
        stream: Stream,
        offer: Preferred,
        saved: SavedKeys,
        events: &mpsc::Sender<Event>,
    ) -> Result<std::result::Result<Connection, (CloseReason, Overheard)>> {
        let overheard = Arc::new(Mutex::new(Overheard::new(Offer::from(&offer))));
        let mut config = Config::default();
        config.preferred = offer;
        // russh asks for 8192 bits, which takes old devices very long.
        config.gex =
            GexParams::new(MIN_GROUP, 3072, 8192).map_err(|error| failed(error.to_string()))?;
        let (stream, open) = Tied::new(stream, overheard.clone());
        let (report_end, mut ended) = watch::channel(None);
        let (key_arrived, key_arrival) = oneshot::channel();
        let device_ports = DevicePorts::default();
        let client = Client {
            address: self.address.clone(),
            known_hosts: self.known_hosts.clone(),
            saved,
            events: events.clone(),
            overheard: overheard.clone(),
            key_arrived: Some(key_arrived),
            ended: report_end,
            device_ports: device_ports.clone(),
        };
        // From here on the user may be reading a question, so there is no limit any more.
        let too_slow = async {
            if timeout(HANDSHAKE_TIMEOUT, key_arrival).await.is_err() {
                return;
            }
            std::future::pending().await
        };
        let handle = tokio::select! {
            result = russh::client::connect_stream(Arc::new(config), stream, client) => result,
            () = too_slow => {
                log_overheard(&overheard, events).await;
                let speaks_ssh = lock(&overheard).version.is_some();
                return Err(lost(if speaks_ssh {
                    "The device stopped answering\nIt may be busy. Try again in a moment."
                } else {
                    "This port doesn't answer as SSH\nCheck the port. SSH is usually on 22."
                }));
            }
        };
        let error = match handle {
            Ok(handle) => {
                return Ok(Ok(Connection {
                    handle,
                    ended,
                    device_ports,
                    _open: open,
                }));
            }
            Err(Failure::Refused(reason)) => return Err(reason),
            Err(Failure::Ssh(error)) => error,
        };
        let end = why_it_ended(&mut ended).await;
        log_overheard(&overheard, events).await;
        let heard = std::mem::replace(&mut *lock(&overheard), Overheard::new(Offer::default()));
        let why = match end {
            Some(End::Message(message)) => may_work_later(closed_by_device(&message)),
            _ => {
                // The log already shows both lists.
                let known =
                    matches!(error, russh::Error::NoCommonAlgo { .. }) && heard.theirs.is_some();
                if !known {
                    log(
                        events,
                        format!("The connection could not be set up: {error}"),
                    )
                    .await;
                }
                explain_handshake(&error, &heard)
            }
        };
        Ok(Err((why, heard)))
    }

    async fn authenticate(
        &self,
        connection: &mut Connection,
        old_algorithms: bool,
        events: &mpsc::Sender<Event>,
    ) -> Result<()> {
        let user = match &self.address.user {
            Some(user) => user.clone(),
            None => {
                let prompt = Prompt {
                    text: "User name".into(),
                    echo: true,
                };
                let login = LoginPrompts {
                    device: self.address.to_string(),
                    prompts: vec![prompt],
                    ..LoginPrompts::default()
                };
                let answer = ask_login(events, login).await?;
                answer.first().map(Secret::text).unwrap_or_default().into()
            }
        };
        let mut login = Login {
            device: SshAddress {
                user: Some(user.clone()),
                ..self.address.clone()
            }
            .to_string(),
            user,
            notice: None,
            keys: Keys::new(
                self.settings.key.clone(),
                self.agents.clone(),
                old_algorithms,
            ),
            connection,
            events,
        };

        // Asks what the device accepts. Some let you straight in.
        let mut outcome = login.none().await?;
        if let Outcome::Refused { methods, .. } = &outcome
            && !methods.contains(&MethodKind::PublicKey)
            && let Some(file) = login.keys.file()
        {
            login.notice = Some(format!(
                "The device does not accept keys, so {file} is not used."
            ));
        }
        let mut tries_left = [
            (MethodKind::PublicKey, 1),
            (MethodKind::KeyboardInteractive, TRIES),
            (MethodKind::Password, TRIES),
        ];
        loop {
            let (methods, one_step_done) = match outcome {
                Outcome::LoggedIn => {
                    log(events, "Logged in".into()).await;
                    return Ok(());
                }
                Outcome::Refused { methods, partial } => (methods, partial),
            };
            if one_step_done {
                login.notice = Some("The device wants one more login step.".into());
                for (_, left) in &mut tries_left {
                    *left = TRIES;
                }
            }
            let usable = tries_left
                .iter_mut()
                .find(|(method, left)| *left > 0 && methods.contains(method));
            let Some((method, left)) = usable else {
                return Err(no_method_left(&methods, &login.keys.trouble));
            };
            *left -= 1;
            outcome = match method {
                MethodKind::PublicKey => {
                    // All of them were tried, unless this is only one step of the login.
                    *left = 0;
                    login.keys(methods).await?
                }
                MethodKind::Password => login.password().await?,
                _ => match login.keyboard_interactive().await? {
                    Some(outcome) => outcome,
                    // It asked nothing, so trying again won't help.
                    None => {
                        *left = 0;
                        Outcome::Refused {
                            methods,
                            partial: false,
                        }
                    }
                },
            };
        }
    }
}

/// `key_trouble` says why no key worked.
fn no_method_left(methods: &MethodSet, key_trouble: &str) -> CloseReason {
    let usable = [MethodKind::KeyboardInteractive, MethodKind::Password];
    if methods.is_empty() || methods.iter().any(|method| usable.contains(method)) {
        return failed(
            "The device did not accept the login\nCheck the user name and password, then reconnect.",
        );
    }
    if methods.contains(&MethodKind::PublicKey) {
        return failed(format!(
            "The device only accepts logins with a key\n{key_trouble}"
        ));
    }
    let names: Vec<&str> = methods.iter().map(Into::into).collect();
    failed(format!(
        "The device only accepts logins with {}\nThis app can't do that yet. Turn on passwords or \
         keys on the device.",
        names.join(", ")
    ))
}

enum Outcome {
    LoggedIn,
    Refused { methods: MethodSet, partial: bool },
}

impl From<AuthResult> for Outcome {
    fn from(result: AuthResult) -> Self {
        match result {
            AuthResult::Success => Self::LoggedIn,
            AuthResult::Failure {
                remaining_methods: methods,
                partial_success: partial,
            } => Self::Refused { methods, partial },
        }
    }
}

struct Login<'a> {
    device: String,
    user: String,
    /// Shown with the next question.
    notice: Option<String>,
    keys: Keys,
    connection: &'a mut Connection,
    events: &'a mpsc::Sender<Event>,
}

impl Login<'_> {
    async fn none(&mut self) -> Result<Outcome> {
        let reply = self.connection.handle.authenticate_none(&self.user);
        let outcome = in_time(reply).await;
        // Nothing secret was sent yet.
        let outcome = self.check(outcome).await.map_err(may_work_later)?;
        if let Outcome::Refused { methods, .. } = &outcome {
            if methods.is_empty() {
                let end = why_it_ended(&mut self.connection.ended).await;
                return Err(may_work_later(ended_early(end)));
            }
            let names: Vec<&str> = methods.iter().map(Into::into).collect();
            let names = names.join(", ");
            log(self.events, format!("The device accepts: {names}")).await;
        }
        Ok(outcome)
    }

    async fn password(&mut self) -> Result<Outcome> {
        let prompt = Prompt {
            text: "Password".into(),
            echo: false,
        };
        let mut answer = self.ask(String::new(), vec![prompt]).await?;
        let password = answer.pop().map_or(String::new(), |a| a.text().to_owned());
        log(self.events, "Trying the password".into()).await;
        let reply = self
            .connection
            .handle
            .authenticate_password(&self.user, password);
        let outcome = in_time(reply).await;
        let outcome = self.check(outcome).await?;
        self.note_failure(&outcome).await;
        Ok(outcome)
    }

    /// Answers the device's own questions. `None` if it refused without asking any.
    async fn keyboard_interactive(&mut self) -> Result<Option<Outcome>> {
        log(self.events, "Answering the device's questions".into()).await;
        let handle = &mut self.connection.handle;
        let reply = handle.authenticate_keyboard_interactive_start(&self.user, None);
        let mut reply = in_time(reply).await;
        let mut asked = false;
        for _ in 0..MAX_ROUNDS {
            let outcome = match reply {
                Ok(KeyboardInteractiveAuthResponse::InfoRequest {
                    name,
                    instructions,
                    prompts,
                }) => {
                    let mut words = printable(&name);
                    for line in printable(&instructions).lines() {
                        words.push('\n');
                        words.push_str(line);
                    }
                    let words = words.trim().to_owned();
                    let answers = if prompts.is_empty() {
                        // Only something to read, such as a warning.
                        print(self.events, &words).await;
                        vec![]
                    } else {
                        asked = true;
                        let prompts = prompts.iter().map(|prompt| Prompt {
                            text: printable(&prompt.prompt).trim().to_owned(),
                            echo: prompt.echo,
                        });
                        let answers = self.ask(words, prompts.collect()).await?;
                        answers.iter().map(|a| a.text().to_owned()).collect()
                    };
                    let handle = &mut self.connection.handle;
                    let next = handle.authenticate_keyboard_interactive_respond(answers);
                    reply = in_time(next).await;
                    continue;
                }
                Ok(KeyboardInteractiveAuthResponse::Success) => Ok(Outcome::LoggedIn),
                Ok(KeyboardInteractiveAuthResponse::Failure {
                    remaining_methods: methods,
                    partial_success: partial,
                }) => Ok(Outcome::Refused { methods, partial }),
                Err(error) => Err(error),
            };
            let outcome = self.check(outcome).await?;
            if !asked && matches!(outcome, Outcome::Refused { partial: false, .. }) {
                return Ok(None);
            }
            self.note_failure(&outcome).await;
            return Ok(Some(outcome));
        }
        Err(failed(format!(
            "The device kept asking login questions\nThe login was stopped after {MAX_ROUNDS} \
             rounds. Reconnect to try again."
        )))
    }

    async fn ask(&mut self, instructions: String, prompts: Vec<Prompt>) -> Result<Vec<Secret>> {
        let login = LoginPrompts {
            device: self.device.clone(),
            notice: self.notice.take(),
            instructions,
            prompts,
        };
        match self.ask_anything(Question::Login(login)).await? {
            Answer::Login(texts) => Ok(texts),
            _ => Err(CloseReason::Requested),
        }
    }

    async fn ask_anything(&mut self, question: Question) -> Result<Answer> {
        // A device hangs up if the answer takes too long.
        tokio::select! {
            answer = ask(self.events, question) => answer,
            end = why_it_ended(&mut self.connection.ended) => Err(ended_early(end)),
        }
    }

    /// Notices a connection that ended, which russh can report as a refused login.
    async fn check<T: Into<Outcome>>(&mut self, reply: Reply<T>) -> Result<Outcome> {
        let outcome = match reply {
            Ok(reply) => reply.into(),
            Err(Some(_)) => {
                return Err(ended_early(why_it_ended(&mut self.connection.ended).await));
            }
            Err(None) => {
                return Err(failed(
                    "The device did not answer the login\nIts login server may be down. Try again \
                     in a moment.",
                ));
            }
        };
        // Without any method left there is nothing to go on with, and russh hangs up.
        if matches!(&outcome, Outcome::Refused { methods, .. } if methods.is_empty())
            && let Some(End::Message(message)) = why_it_ended(&mut self.connection.ended).await
        {
            return Err(closed_by_device(&message));
        }
        Ok(outcome)
    }

    async fn note_failure(&mut self, outcome: &Outcome) {
        if matches!(outcome, Outcome::Refused { partial: false, .. }) {
            log(self.events, "The device refused the login".into()).await;
            self.notice = Some("That login was not accepted. Try again.".into());
        }
    }
}

/// `Err(None)` when no reply came in time.
type Reply<T> = std::result::Result<T, Option<russh::Error>>;

async fn in_time<T>(reply: impl Future<Output = std::result::Result<T, russh::Error>>) -> Reply<T> {
    match timeout(LOGIN_TIMEOUT, reply).await {
        Ok(reply) => reply.map_err(Some),
        Err(_) => Err(None),
    }
}

/// Asks through the session. If it is closed instead, that is what the error says.
async fn ask(events: &mpsc::Sender<Event>, question: Question) -> Result<Answer> {
    let (sender, answer) = oneshot::channel();
    let _ = events.send(Event::Question(question, sender)).await;
    answer.await.map_err(|_| CloseReason::Requested)
}

async fn ask_login(events: &mpsc::Sender<Event>, login: LoginPrompts) -> Result<Vec<Secret>> {
    match ask(events, Question::Login(login)).await? {
        Answer::Login(texts) => Ok(texts),
        _ => Err(CloseReason::Requested),
    }
}

struct Connection {
    handle: Handle<Client>,
    /// Set when the connection has ended by itself.
    ended: watch::Receiver<Option<End>>,
    device_ports: DevicePorts,
    /// Hangs up when dropped.
    _open: oneshot::Sender<()>,
}

#[derive(Clone, Debug)]
enum End {
    /// The device closed it, without saying why.
    Closed,
    /// The device closed it on purpose. The text can be empty.
    Goodbye,
    /// The device closed it and said what was wrong.
    Message(String),
    /// The log says how.
    Broken,
}

/// Waits for the end of the connection. `None` if there is no more to know.
async fn why_it_ended(ended: &mut watch::Receiver<Option<End>>) -> Option<End> {
    match ended.wait_for(Option::is_some).await {
        Ok(end) => end.clone(),
        Err(_) => None,
    }
}

fn closed_by_device(message: &str) -> CloseReason {
    // A second line break would leave the rest unread.
    let message: Vec<&str> = message.split_whitespace().collect();
    failed(format!(
        "The device closed the connection\nIt said: {}",
        message.join(" ")
    ))
}

/// The end came before the login was finished.
fn ended_early(end: Option<End>) -> CloseReason {
    match end {
        Some(End::Message(message)) => closed_by_device(&message),
        Some(End::Broken) => failed(
            "The connection was lost during the login\nCheck your network or VPN, then reconnect.",
        ),
        _ => failed(
            "The device closed the connection during the login\nIt may limit the time or the \
             number of tries. Reconnect to try again.",
        ),
    }
}

fn explain_handshake(error: &russh::Error, heard: &Overheard) -> CloseReason {
    let only_version_1 =
        |version: &String| version.starts_with("SSH-1.") && !version.starts_with("SSH-1.99-");
    if heard.version.as_ref().is_some_and(only_version_1) {
        return failed(
            "The device only speaks SSH version 1\nThat version isn't secure, so this app doesn't \
             have it. Turn on version 2 on the device.",
        );
    }
    if heard.version.is_none()
        && let Some(greeting) = heard.greeting.first()
    {
        // Such as that it has too many connections right now.
        return lost(format!(
            "The device did not start an SSH connection\nIt said: {greeting}"
        ));
    }
    if let Some((_, Some(size))) = &heard.key
        && *size < MIN_RSA_KEY
    {
        return failed(format!(
            "The device's RSA key is too short, with only {size} bits\nGenerate a new one on the \
             device, with at least {MIN_RSA_KEY} bits."
        ));
    }
    if let Some(size) = heard.group_bits
        && size < MIN_GROUP
    {
        return failed(format!(
            "The device's key exchange is too weak, with only {size} bits\nRaise it to at least \
             {MIN_GROUP} in the device's SSH settings."
        ));
    }
    match error {
        // `log_in` knows more about every other kind.
        russh::Error::NoCommonAlgo { .. } => failed(
            "The device and this app have no algorithm in common\nThe log shows what each offers.",
        ),
        russh::Error::Version => {
            lost("This port doesn't answer as SSH\nCheck the port. SSH is usually on 22.")
        }
        russh::Error::Disconnect | russh::Error::HUP => lost(
            "The device closed the connection before the login\nIt may have too many sessions \
             open, or not allow your address.",
        ),
        // The device can go away at any point.
        russh::Error::IO(_) => {
            lost("The secure connection could not be set up\nThe log shows how far it got.")
        }
        _ => failed("The secure connection could not be set up\nThe log shows how far it got."),
    }
}

fn without_user(address: &SshAddress) -> String {
    SshAddress {
        user: None,
        ..address.clone()
    }
    .to_string()
}

fn nothing_in_common(missing: &[Missing]) -> String {
    format!(
        "This app doesn't have the {} that the device needs\nIt offers only {}. Turn on newer ones \
         on the device, if it has any.",
        kinds(missing, " or "),
        offers(missing)
    )
}

fn kinds(missing: &[Missing], and: &str) -> String {
    let kinds: Vec<&str> = missing.iter().map(|one| one.kind.plural()).collect();
    kinds.join(and)
}

/// What the device has of the missing kinds. The log has the whole list.
fn offers(missing: &[Missing]) -> String {
    let mut names: Vec<&str> = (missing.iter())
        .flat_map(|one| one.theirs.iter().map(String::as_str))
        .collect();
    if names.is_empty() {
        return "none".into();
    }
    let more = names.len().saturating_sub(MAX_NAMED);
    names.truncate(MAX_NAMED);
    let names = names.join(", ");
    match more {
        0 => names,
        more => format!("{names} and {more} more"),
    }
}

/// The last line of the connection log. Nobody reads it after closing the session.
fn why_for_log(reason: &CloseReason) -> Option<String> {
    match reason {
        CloseReason::Failed(why) | CloseReason::Lost(why) => Some(why.replace('\n', ". ")),
        CloseReason::HostKeyChanged(_) => {
            Some("The device's key is not the saved one, so the connection was stopped".into())
        }
        CloseReason::Exited { code } => Some(format!("The session ended with code {code}")),
        CloseReason::Ended => Some("The device closed the connection".into()),
        CloseReason::Requested | CloseReason::NotStarted => None,
    }
}

fn lock(overheard: &Mutex<Overheard>) -> std::sync::MutexGuard<'_, Overheard> {
    overheard.lock().unwrap_or_else(PoisonError::into_inner)
}

async fn log_overheard(overheard: &Mutex<Overheard>, events: &mpsc::Sender<Event>) {
    let lines = lock(overheard).describe();
    for line in lines {
        log(events, line).await;
    }
}

/// What russh calls while the connection runs.
struct Client {
    address: SshAddress,
    known_hosts: KnownHosts,
    saved: SavedKeys,
    events: mpsc::Sender<Event>,
    overheard: Arc<Mutex<Overheard>>,
    key_arrived: Option<oneshot::Sender<()>>,
    ended: watch::Sender<Option<End>>,
    device_ports: DevicePorts,
}

#[derive(Debug)]
enum Failure {
    Ssh(russh::Error),
    /// We ended it ourselves, for this reason.
    Refused(CloseReason),
}

impl From<russh::Error> for Failure {
    fn from(error: russh::Error) -> Self {
        Self::Ssh(error)
    }
}

impl Handler for Client {
    type Error = Failure;

    async fn check_server_key(
        &mut self,
        key: &PublicKeyOrCertificate,
    ) -> std::result::Result<bool, Failure> {
        if let Some(arrived) = self.key_arrived.take() {
            let _ = arrived.send(());
            log_overheard(&self.overheard, &self.events).await;
        }
        let PublicKeyOrCertificate::PublicKey { key, .. } = key else {
            // We never ask for one.
            return Err(Failure::Refused(failed(
                "The device sent a certificate instead of a key\nThis app can't check those yet.",
            )));
        };
        self.check_key(key).await.map_err(Failure::Refused)?;
        Ok(true)
    }

    async fn auth_banner(
        &mut self,
        banner: &str,
        _: &mut russh::client::Session,
    ) -> std::result::Result<(), Failure> {
        print(&self.events, &printable(banner)).await;
        Ok(())
    }

    async fn server_channel_open_forwarded_tcpip(
        &mut self,
        channel: Channel<Msg>,
        _: &str,
        port: u32,
        _: &str,
        _: u32,
        reply: ChannelOpenHandle,
        _: &mut russh::client::Session,
    ) -> std::result::Result<(), Failure> {
        self.device_ports.connected(port, channel, reply);
        Ok(())
    }

    async fn disconnected(
        &mut self,
        reason: DisconnectReason<Failure>,
    ) -> std::result::Result<(), Failure> {
        let end = match reason {
            DisconnectReason::ReceivedDisconnect(info) => {
                let message = printable(&info.message).trim().to_owned();
                if matches!(info.reason_code, Disconnect::ByApplication) || message.is_empty() {
                    End::Goodbye
                } else {
                    End::Message(message)
                }
            }
            DisconnectReason::Error(Failure::Ssh(error)) => match error {
                russh::Error::Disconnect | russh::Error::HUP => End::Closed,
                russh::Error::IO(error) if error.kind() == std::io::ErrorKind::UnexpectedEof => {
                    End::Closed
                }
                error => {
                    log(&self.events, format!("The connection broke: {error}")).await;
                    End::Broken
                }
            },
            DisconnectReason::Error(Failure::Refused(_)) => End::Closed,
        };
        self.ended.send_replace(Some(end));
        Ok(())
    }
}

impl Client {
    /// Returns only if the device may be trusted.
    async fn check_key(&self, key: &PublicKey) -> Result<()> {
        let info = KeyInfo::new(key);
        log(&self.events, format!("The device's key is {info}")).await;
        match self.saved.check(&self.address, key) {
            Verdict::Known => return Ok(()),
            Verdict::Unknown => {}
            Verdict::Changed(change) => return Err(CloseReason::HostKeyChanged(change)),
            Verdict::Revoked(file, line) => {
                return Err(failed(format!(
                    "The device's key is marked as revoked\nDon't trust this device before you know \
                     why. The mark is in {}, line {line}.",
                    file.display()
                )));
            }
        }

        let question = Question::NewHostKey {
            device: without_user(&self.address),
            key: info,
        };
        let save = match ask(&self.events, question).await? {
            Answer::TrustKey { save } => save,
            _ => return Err(CloseReason::Requested),
        };
        if !save {
            return Ok(());
        }
        let (hosts, address, key) = (self.known_hosts.clone(), self.address.clone(), key.clone());
        let saved = tokio::task::spawn_blocking(move || hosts.save(&address, &key)).await;
        let error = match saved {
            Ok(Ok(())) => return Ok(()),
            Ok(Err(error)) => error.to_string(),
            Err(error) => error.to_string(),
        };
        log(&self.events, format!("Saving the key failed: {error}")).await;
        Err(failed(format!(
            "The device's key could not be saved\nChoose \"Connect once\" next time, or check the \
             file {}.",
            self.known_hosts.ours.display()
        )))
    }
}

/// Runs the connection until it ends, with a shell if there is a name for the terminal.
async fn run(
    connection: Connection,
    terminal: Option<&str>,
    events: mpsc::Sender<Event>,
    input: mpsc::UnboundedReceiver<Input>,
    size: watch::Receiver<WindowSize>,
) -> Result<CloseReason> {
    let Connection {
        handle,
        ended,
        device_ports,
        _open,
    } = connection;
    // Files have channels of their own. They end with the connection, whoever still has them.
    let handle = Arc::new(handle);
    let (ports, end) = (device_ports, ended.clone());
    let reason = match terminal {
        Some(terminal) => run_shell(&handle, end, ports, terminal, events, input, size).await,
        None => run_without_shell(&handle, end, ports, events, input, size).await,
    };
    say_goodbye(&handle, ended).await;
    reason
}

async fn say_goodbye(handle: &Handle<Client>, mut ended: watch::Receiver<Option<End>>) {
    let goodbye = async {
        let sent = handle.disconnect(Disconnect::ByApplication, "", "").await;
        if sent.is_ok() {
            let _ = ended.wait_for(Option::is_some).await;
        }
    };
    let _ = timeout(GOODBYE_TIMEOUT, goodbye).await;
}

/// When a jump host is lost, all that a device behind it shows is the end of its connection.
pub(crate) fn explain_lost_jump(
    hop: Option<&Hop>,
    reason: Result<CloseReason>,
) -> Result<CloseReason> {
    let (Ok(why) | Err(why)) = &reason;
    let unexpected = matches!(
        why,
        CloseReason::Ended | CloseReason::Lost(_) | CloseReason::Failed(_)
    );
    match hop.and_then(Hop::lost) {
        Some(lost) if unexpected => Err(lost),
        _ => reason,
    }
}

/// The device is ready. Ports are forwarded while the result runs.
async fn opened(
    handle: &Arc<Handle<Client>>,
    device_ports: DevicePorts,
    events: &mpsc::Sender<Event>,
) -> Forwards {
    let (forwards, forwarder) = Forwards::new(handle.clone(), device_ports);
    let _ = events.send(Event::Opened).await;
    let _ = events.send(Event::Files(Files::new(handle.clone()))).await;
    let _ = events.send(Event::Forwarding(forwarder)).await;
    forwards
}

async fn run_without_shell(
    handle: &Arc<Handle<Client>>,
    mut ended: watch::Receiver<Option<End>>,
    device_ports: DevicePorts,
    events: mpsc::Sender<Event>,
    mut input: mpsc::UnboundedReceiver<Input>,
    mut size: watch::Receiver<WindowSize>,
) -> Result<CloseReason> {
    let forwards = opened(handle, device_ports, &events).await;
    let writing = async {
        while let Some(input) = input.recv().await {
            match input {
                Input::KeepAlive => {
                    let _ = handle.send_keepalive(true).await;
                }
                Input::Report(sent) => sent.report(),
                Input::Bytes(_) | Input::Break => {}
            }
        }
        std::future::pending::<()>().await
    };
    tokio::select! {
        end = why_it_ended(&mut ended) => how_it_closed(end),
        () = writing => unreachable!("writing never ends by itself"),
        () = forwards.run() => unreachable!("forwarding never ends by itself"),
        () = session_closed(&mut size) => Ok(CloseReason::Requested),
    }
}

/// For an end that came after the login, without the code of a shell.
fn how_it_closed(end: Option<End>) -> Result<CloseReason> {
    match end {
        Some(End::Message(message)) => Err(may_work_later(closed_by_device(&message))),
        Some(End::Broken) => Err(dial::connection_lost()),
        _ => Ok(CloseReason::Ended),
    }
}

async fn run_shell(
    handle: &Arc<Handle<Client>>,
    mut ended: watch::Receiver<Option<End>>,
    device_ports: DevicePorts,
    terminal: &str,
    events: mpsc::Sender<Event>,
    mut input: mpsc::UnboundedReceiver<Input>,
    mut size: watch::Receiver<WindowSize>,
) -> Result<CloseReason> {
    let mut closing = size.clone();
    let opening = async {
        let channel = handle.channel_open_session().await?;
        let WindowSize { columns, rows } = *size.borrow_and_update();
        let (columns, rows) = (columns.into(), rows.into());
        channel
            .request_pty(true, terminal, columns, rows, 0, 0, &[])
            .await?;
        channel.request_shell(true).await?;
        Ok::<_, russh::Error>(channel)
    };
    let channel = tokio::select! {
        channel = opening => channel,
        () = session_closed(&mut closing) => return Ok(CloseReason::Requested),
    };
    let channel = match channel {
        Ok(channel) => channel,
        Err(russh::Error::ChannelOpenFailure(why)) => {
            log(&events, format!("The device refused a session: {why:?}")).await;
            return Err(lost(
                "The device refused to open a session\nIt may have too many open already.",
            ));
        }
        Err(_) => {
            let end = why_it_ended(&mut ended).await;
            return Err(may_work_later(ended_early(end)));
        }
    };
    // Some devices never confirm a shell, and a TL1 port can stay silent until it is spoken to,
    // so there is nothing to wait for.
    let forwards = opened(handle, device_ports, &events).await;

    let (mut reader, writer) = channel.split();
    let reading = async {
        let mut exit_code = None;
        let mut replies = 0;
        loop {
            match reader.wait().await {
                Some(ChannelMsg::Data { data } | ChannelMsg::ExtendedData { data, .. }) => {
                    for piece in data.chunks(MAX_OUTPUT) {
                        // This fails only when the session has closed.
                        let _ = events.send(Event::Output(piece.to_vec())).await;
                    }
                }
                Some(ChannelMsg::ExitStatus { exit_status }) => exit_code = Some(exit_status),
                Some(ChannelMsg::Success) => replies += 1,
                Some(ChannelMsg::Failure) => {
                    replies += 1;
                    // The replies come in the order of the requests: terminal, then shell.
                    if replies == 2 {
                        return Err(failed(
                            "The device refused to start a shell\nThis user may not be allowed to \
                             have one.",
                        ));
                    }
                    log(&events, "The device refused a terminal".into()).await;
                }
                Some(ChannelMsg::Close) => {
                    return Ok(match exit_code {
                        Some(code) => CloseReason::Exited { code },
                        None => CloseReason::Ended,
                    });
                }
                Some(_) => {}
                None => break,
            }
        }
        if let Some(code) = exit_code {
            return Ok(CloseReason::Exited { code });
        }
        how_it_closed(why_it_ended(&mut ended).await)
    };
    // These have their own loops, so that a device that doesn't read can't hold up its output,
    // a new size or closing.
    let writing = async {
        while let Some(input) = input.recv().await {
            let bytes = match input {
                Input::Bytes(bytes) => bytes,
                // russh has no way to send SSH's break request.
                Input::Break => continue,
                Input::KeepAlive => {
                    // Asks for a reply, as OpenSSH does, but nothing depends on getting one.
                    let _ = handle.send_keepalive(true).await;
                    continue;
                }
                // Sending waits until the device has room, so by now it has all gone out.
                Input::Report(sent) => {
                    sent.report();
                    continue;
                }
            };
            if writer.data_bytes(bytes).await.is_err() {
                break;
            }
        }
        // `reading` tells how it ended.
        std::future::pending::<()>().await
    };
    let resizing = async {
        while size.changed().await.is_ok() {
            let WindowSize { columns, rows } = *size.borrow_and_update();
            let _ = writer
                .window_change(columns.into(), rows.into(), 0, 0)
                .await;
        }
    };
    tokio::select! {
        reason = reading => reason,
        () = writing => unreachable!("writing never ends by itself"),
        () = resizing => Ok(CloseReason::Requested),
        () = forwards.run() => unreachable!("forwarding never ends by itself"),
        () = session_closed(&mut closing) => Ok(CloseReason::Requested),
    }
}

/// Returns when the session wants the connection closed.
async fn session_closed(size: &mut watch::Receiver<WindowSize>) {
    while size.changed().await.is_ok() {}
}

/// Shows the device's words in the terminal.
async fn print(events: &mpsc::Sender<Event>, text: &str) {
    let mut output = text.trim_end().replace('\n', "\r\n");
    if output.is_empty() {
        return;
    }
    output.push_str("\r\n");
    for piece in output.as_bytes().chunks(MAX_OUTPUT) {
        let _ = events.send(Event::Output(piece.to_vec())).await;
    }
}

/// Text from a device that isn't trusted yet, without anything that could control the terminal.
fn printable(text: &str) -> String {
    text.replace("\r\n", "\n")
        .chars()
        .map(|c| if c == '\r' { '\n' } else { c })
        .filter(|&c| matches!(c, '\n' | '\t') || !c.is_control())
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn device_text_cannot_control_the_terminal() {
        assert_eq!(
            printable("Hi\r\nthere\rnow\x1b[6n\x07\u{9b}2J\tok\n"),
            "Hi\nthere\nnow[6n2J\tok\n"
        );
    }
}
