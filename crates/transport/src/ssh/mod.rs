//! SSH, with russh.
//!
//! russh runs each connection as its own task. [`Client`] is what it calls, and the functions
//! here follow one connection from the first address to the end of the shell.

mod algorithms;
mod tied;

use std::sync::Arc;
use std::time::Duration;

use russh::client::{
    AuthResult, Config, DisconnectReason, GexParams, Handle, Handler,
    KeyboardInteractiveAuthResponse,
};
use russh::keys::{PublicKey, PublicKeyOrCertificate};
use russh::{ChannelMsg, Disconnect, MethodKind, MethodSet};
use tokio::sync::{mpsc, oneshot, watch};
use tokio::time::timeout;

use crate::dial::{self, log};
use crate::known_hosts::{SavedKeys, Verdict};
use crate::{
    Answer, CloseReason, Event, Input, KeyInfo, KnownHosts, Link, LoginPrompts, MAX_OUTPUT, Prompt,
    Question, Secret, SshAddress, Transport, WindowSize, runtime,
};
use tied::Tied;

const TERMINAL: &str = "xterm-256color";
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

/// A login to a device over SSH.
#[derive(Clone, Debug)]
pub struct Ssh {
    pub address: SshAddress,
    pub known_hosts: KnownHosts,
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
            // This fails when the session closed first and nobody is listening.
            let _ = events.send(Event::Closed(reason)).await;
        });
    }
}

type Result<T> = std::result::Result<T, CloseReason>;

fn failed(why: impl Into<String>) -> CloseReason {
    CloseReason::Failed(why.into())
}

impl Ssh {
    async fn run(self, link: Link) -> Result<CloseReason> {
        let Link {
            events,
            input,
            size,
        } = link;
        let mut closing = size.clone();
        let connection = tokio::select! {
            connection = self.log_in(&events) => connection?,
            () = session_closed(&mut closing) => return Ok(CloseReason::Requested),
        };
        run_shell(connection, events, input, size).await
    }

    async fn log_in(&self, events: &mpsc::Sender<Event>) -> Result<Connection> {
        let saved = self.load_known_hosts().await?;
        let (host, port) = (&self.address.host, self.address.port);
        let stream = dial::connect(host, port, events).await.map_err(failed)?;
        let mut connection = self.shake_hands(stream, saved, events).await?;
        self.authenticate(&mut connection, events).await?;
        Ok(connection)
    }

    async fn load_known_hosts(&self) -> Result<SavedKeys> {
        let (hosts, address) = (self.known_hosts.clone(), self.address.clone());
        tokio::task::spawn_blocking(move || hosts.load(&address))
            .await
            .map_err(|error| failed(error.to_string()))?
            .map_err(failed)
    }

    async fn shake_hands(
        &self,
        stream: tokio::net::TcpStream,
        saved: SavedKeys,
        events: &mpsc::Sender<Event>,
    ) -> Result<Connection> {
        let mut config = Config::default();
        config.preferred = algorithms::offered(saved.algorithms());
        // russh asks for 8192 bits, which takes old devices very long.
        config.gex = GexParams::new(2048, 3072, 8192).map_err(|error| failed(error.to_string()))?;
        let (stream, open) = Tied::new(stream);
        let (report_end, mut ended) = watch::channel(None);
        let (key_arrived, key_arrival) = oneshot::channel();
        let client = Client {
            address: self.address.clone(),
            known_hosts: self.known_hosts.clone(),
            saved,
            events: events.clone(),
            key_arrived: Some(key_arrived),
            ended: report_end,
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
            () = too_slow => return Err(failed(
                "The device accepted the connection but did not finish setting it up. It may \
                 not be an SSH port.",
            )),
        };
        match handle {
            Ok(handle) => Ok(Connection {
                handle,
                ended,
                _open: open,
            }),
            Err(Failure::Refused(reason)) => Err(reason),
            Err(Failure::Ssh(error)) => Err(match why_it_ended(&mut ended).await {
                Some(End::Message(message)) => closed_by_device(&message),
                _ => failed(explain_handshake(&error)),
            }),
        }
    }

    async fn authenticate(
        &self,
        connection: &mut Connection,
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
            connection,
            events,
        };

        // Asks what the device accepts. Some let you straight in.
        let mut outcome = login.none().await?;
        let mut tries_left = [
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
                return Err(no_method_left(&methods));
            };
            *left -= 1;
            outcome = if *method == MethodKind::Password {
                login.password().await?
            } else {
                match login.keyboard_interactive().await? {
                    Some(outcome) => outcome,
                    // It asked nothing, so trying again won't help.
                    None => {
                        *left = 0;
                        Outcome::Refused {
                            methods,
                            partial: false,
                        }
                    }
                }
            };
        }
    }
}

fn no_method_left(methods: &MethodSet) -> CloseReason {
    let usable = [MethodKind::KeyboardInteractive, MethodKind::Password];
    if methods.is_empty() || methods.iter().any(|method| usable.contains(method)) {
        return failed("The login failed. The device did not accept the user name or password.");
    }
    let names: Vec<&str> = methods.iter().map(Into::into).collect();
    failed(format!(
        "The device only accepts logins with {}, which this version can't do yet.",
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
    connection: &'a mut Connection,
    events: &'a mpsc::Sender<Event>,
}

impl Login<'_> {
    async fn none(&mut self) -> Result<Outcome> {
        let reply = self.connection.handle.authenticate_none(&self.user);
        let outcome = in_time(reply).await;
        let outcome = self.check(outcome).await?;
        if let Outcome::Refused { methods, .. } = &outcome {
            if methods.is_empty() {
                return Err(ended_early(why_it_ended(&mut self.connection.ended).await));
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
        Err(failed("The device kept asking login questions."))
    }

    async fn ask(&mut self, instructions: String, prompts: Vec<Prompt>) -> Result<Vec<Secret>> {
        let login = LoginPrompts {
            device: self.device.clone(),
            notice: self.notice.take(),
            instructions,
            prompts,
        };
        // A device hangs up if the answer takes too long.
        tokio::select! {
            answer = ask_login(self.events, login) => answer,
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
            Err(None) => return Err(failed("The device did not answer the login.")),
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
        Answer::TrustKey { .. } => Err(CloseReason::Requested),
    }
}

struct Connection {
    handle: Handle<Client>,
    /// Set when the connection has ended by itself.
    ended: watch::Receiver<Option<End>>,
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
    Broken(String),
}

/// Waits for the end of the connection. `None` if there is no more to know.
async fn why_it_ended(ended: &mut watch::Receiver<Option<End>>) -> Option<End> {
    match ended.wait_for(Option::is_some).await {
        Ok(end) => end.clone(),
        Err(_) => None,
    }
}

fn closed_by_device(message: &str) -> CloseReason {
    failed(format!("The device closed the connection: {message}"))
}

/// The end came before the login was finished.
fn ended_early(end: Option<End>) -> CloseReason {
    match end {
        Some(End::Message(message)) => closed_by_device(&message),
        Some(End::Broken(error)) => failed(format!("The connection was lost: {error}")),
        _ => failed("The device closed the connection during the login."),
    }
}

fn explain_handshake(error: &russh::Error) -> String {
    match error {
        russh::Error::NoCommonAlgo { kind, theirs, .. } => format!(
            "The device only offers {} that are not allowed here: {}",
            algorithms::name(kind),
            printable(&theirs.join(", "))
        ),
        russh::Error::Version => "The device does not speak SSH version 2 on this port.".into(),
        russh::Error::Disconnect | russh::Error::HUP => {
            "The device closed the connection before the login.".into()
        }
        error => format!("The secure connection could not be set up: {error}"),
    }
}

/// What russh calls while the connection runs.
struct Client {
    address: SshAddress,
    known_hosts: KnownHosts,
    saved: SavedKeys,
    events: mpsc::Sender<Event>,
    key_arrived: Option<oneshot::Sender<()>>,
    ended: watch::Sender<Option<End>>,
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
        }
        let PublicKeyOrCertificate::PublicKey { key, .. } = key else {
            // We never ask for one.
            return Err(Failure::Refused(failed("The device sent a certificate.")));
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
                error => End::Broken(error.to_string()),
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
                    "The device's key is marked as revoked in {}, line {line}.",
                    file.display()
                )));
            }
        }

        let question = Question::NewHostKey {
            device: SshAddress {
                user: None,
                ..self.address.clone()
            }
            .to_string(),
            key: info,
        };
        let save = match ask(&self.events, question).await? {
            Answer::TrustKey { save } => save,
            Answer::Login(_) => return Err(CloseReason::Requested),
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
        Err(failed(format!(
            "The key could not be saved in {}: {error}. You can still connect without saving it.",
            self.known_hosts.ours.display()
        )))
    }
}

async fn run_shell(
    connection: Connection,
    events: mpsc::Sender<Event>,
    mut input: mpsc::UnboundedReceiver<Input>,
    mut size: watch::Receiver<WindowSize>,
) -> Result<CloseReason> {
    let mut ended = connection.ended.clone();
    let mut closing = size.clone();
    let handle = &connection.handle;
    let opened = async {
        let channel = handle.channel_open_session().await?;
        let WindowSize { columns, rows } = *size.borrow_and_update();
        let (columns, rows) = (columns.into(), rows.into());
        channel
            .request_pty(true, TERMINAL, columns, rows, 0, 0, &[])
            .await?;
        channel.request_shell(true).await?;
        Ok::<_, russh::Error>(channel)
    };
    let channel = tokio::select! {
        channel = opened => channel,
        () = session_closed(&mut closing) => return Ok(CloseReason::Requested),
    };
    let channel = match channel {
        Ok(channel) => channel,
        Err(russh::Error::ChannelOpenFailure(why)) => {
            return Err(failed(format!(
                "The device refused to open a session: {why:?}"
            )));
        }
        Err(_) => return Err(ended_early(why_it_ended(&mut ended).await)),
    };
    // Some devices never confirm a shell, and a TL1 port can stay silent until it is spoken to,
    // so there is nothing to wait for.
    let _ = events.send(Event::Opened).await;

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
                        return Err(failed("The device refused to start a shell."));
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
        match why_it_ended(&mut ended).await {
            Some(End::Message(message)) => Err(closed_by_device(&message)),
            Some(End::Broken(error)) => Err(failed(format!("The connection was lost: {error}"))),
            _ => Ok(CloseReason::Ended),
        }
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
    let reason = tokio::select! {
        reason = reading => reason,
        () = writing => unreachable!("writing never ends by itself"),
        () = resizing => Ok(CloseReason::Requested),
        () = session_closed(&mut closing) => Ok(CloseReason::Requested),
    };

    let goodbye = async {
        let sent = handle.disconnect(Disconnect::ByApplication, "", "").await;
        if sent.is_ok() {
            let mut ended = connection.ended.clone();
            let _ = ended.wait_for(Option::is_some).await;
        }
    };
    let _ = timeout(GOODBYE_TIMEOUT, goodbye).await;
    reason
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
