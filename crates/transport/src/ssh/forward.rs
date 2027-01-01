//! Port forwarding: other connections, carried inside an SSH connection.
//!
//! Each forward is a task, and so is each connection it carries. russh keeps the channels apart, so
//! one that is slow or full doesn't hold up the terminal.

use std::collections::HashMap;
use std::fmt;
use std::io::{self, ErrorKind};
use std::net::Ipv4Addr;
use std::str::FromStr;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use russh::client::{ChannelOpenHandle, Handle, Msg};
use russh::{Channel, ChannelMsg, ChannelOpenFailure, ChannelWriteHalf};
use tokio::io::AsyncWriteExt as _;
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::{Notify, mpsc};
use tokio::task::{JoinHandle, JoinSet};
use tokio::time::timeout;

use super::Client;
use crate::address::{host_and_port, write_place};
use crate::runtime;

/// For a device to open or close a port. Some never answer.
const REPLY_TIMEOUT: Duration = Duration::from_secs(20);
/// For reaching a target from this computer.
const CONNECT_TIMEOUT: Duration = Duration::from_secs(15);
/// After the system could not hand over a connection, such as with too many files open.
const ACCEPT_PAUSE: Duration = Duration::from_millis(200);

/// Which side listens.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ForwardFrom {
    /// This computer listens, and the device connects to the target.
    #[default]
    Here,
    /// The device listens, and this computer connects to the target.
    Device,
}

/// A port on one side that leads to a target on the other.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Forward {
    pub from: ForwardFrom,
    /// The port to listen on. 0 takes any free one.
    pub port: u16,
    /// Whether other computers can use the port too.
    pub shared: bool,
    pub target: ForwardTarget,
}

/// Where a forward leads: `host:port`. The side that connects to it also looks up its name.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ForwardTarget {
    pub host: String,
    pub port: u16,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct InvalidForwardTarget;

impl fmt::Display for InvalidForwardTarget {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("expected host:port, for example 192.0.2.1:443 or [2001:db8::1]:443")
    }
}

impl std::error::Error for InvalidForwardTarget {}

impl FromStr for ForwardTarget {
    type Err = InvalidForwardTarget;

    fn from_str(text: &str) -> Result<Self, InvalidForwardTarget> {
        // There is no usual port, and 0 is refused.
        let (host, port) = host_and_port(text, 0).ok_or(InvalidForwardTarget)?;
        Ok(Self { host, port })
    }
}

impl fmt::Display for ForwardTarget {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write_place(f, &self.host, self.port, 0)
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum ForwardState {
    /// It starts when the session is connected.
    #[default]
    Waiting,
    Starting,
    Listening {
        port: u16,
    },
    Failed(String),
}

/// How a forward is doing.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ForwardProgress {
    pub state: ForwardState,
    /// How many connections it carries now.
    pub connections: usize,
    /// Why the latest connection didn't reach the target. Gone once one does.
    pub problem: Option<String>,
}

/// Starts and stops the forwards of one SSH connection. They all end with it.
#[derive(Clone, Debug)]
pub struct Forwarder(mpsc::UnboundedSender<Command>);

/// Progress goes here, with the forward's ID.
pub type ForwardReports = mpsc::UnboundedSender<(u64, ForwardProgress)>;

#[derive(Debug)]
enum Command {
    Start(u64, Forward, ForwardReports),
    Stop(u64),
}

impl Forwarder {
    /// The ID must not be in use. Nothing happens if the connection has ended.
    pub fn start(&self, id: u64, forward: Forward, reports: ForwardReports) {
        let _ = self.0.send(Command::Start(id, forward, reports));
    }

    /// Also ends the connections that it carries.
    pub fn stop(&self, id: u64) {
        let _ = self.0.send(Command::Stop(id));
    }
}

/// Runs the forwards of one SSH connection, until it is dropped.
pub(super) struct Forwards {
    handle: Arc<Handle<Client>>,
    device_ports: DevicePorts,
    commands: mpsc::UnboundedReceiver<Command>,
    running: HashMap<u64, Running>,
}

/// Ends when dropped.
struct Running {
    task: JoinHandle<()>,
    report: Report,
}

impl Drop for Running {
    fn drop(&mut self) {
        self.task.abort();
    }
}

impl Forwards {
    pub(super) fn new(handle: Arc<Handle<Client>>, device_ports: DevicePorts) -> (Self, Forwarder) {
        let (sender, commands) = mpsc::unbounded_channel();
        let forwards = Self {
            handle,
            device_ports,
            commands,
            running: HashMap::new(),
        };
        (forwards, Forwarder(sender))
    }

    /// Never ends by itself.
    pub(super) async fn run(mut self) {
        while let Some(command) = self.commands.recv().await {
            match command {
                Command::Start(id, forward, reports) => {
                    let report = Report::new(id, reports);
                    let (handle, reporting) = (self.handle.clone(), report.clone());
                    let task = match forward.from {
                        ForwardFrom::Here => tokio::spawn(listen_here(forward, handle, reporting)),
                        ForwardFrom::Device => {
                            let ports = self.device_ports.clone();
                            tokio::spawn(listen_on_device(id, forward, handle, ports, reporting))
                        }
                    };
                    self.running.insert(id, Running { task, report });
                }
                Command::Stop(id) => self.stop(id).await,
            }
        }
        std::future::pending().await
    }

    /// Waits until the port is free, because the next command may want it.
    async fn stop(&mut self, id: u64) {
        let Some(mut running) = self.running.remove(&id) else {
            return;
        };
        // Its connections end a little later, when the ID may belong to another one already.
        running.report.stop();
        running.task.abort();
        let _ = (&mut running.task).await;
        if let Some((address, port)) = self.device_ports.remove(id) {
            let cancel = self.handle.cancel_tcpip_forward(address, port.into());
            // If the device doesn't do it, its connections are refused from now on.
            let _ = timeout(REPLY_TIMEOUT, cancel).await;
        }
    }
}

async fn listen_here(forward: Forward, handle: Arc<Handle<Client>>, report: Report) {
    let address = match forward.shared {
        true => Ipv4Addr::UNSPECIFIED,
        false => Ipv4Addr::LOCALHOST,
    };
    report.state(ForwardState::Starting);
    let listening = match TcpListener::bind((address, forward.port)).await {
        Ok(listener) => listener.local_addr().map(|address| (listener, address)),
        Err(error) => Err(error),
    };
    let (listener, address) = match listening {
        Ok(listening) => listening,
        Err(error) => {
            report.state(ForwardState::Failed(explain_port(forward.port, &error)));
            return;
        }
    };
    report.state(ForwardState::Listening {
        port: address.port(),
    });
    // Dropping this ends them all.
    let mut connections = JoinSet::new();
    loop {
        tokio::select! {
            accepted = listener.accept() => match accepted {
                Ok((stream, from)) => {
                    let (handle, report) = (handle.clone(), report.clone());
                    let target = forward.target.clone();
                    connections.spawn(async move {
                        let (host, port) = (target.host.clone(), target.port.into());
                        let (from, from_port) = (from.ip().to_string(), from.port().into());
                        let opened =
                            handle.channel_open_direct_tcpip(host, port, from, from_port).await;
                        match opened {
                            Ok(channel) => carry(channel, stream, &report).await,
                            Err(russh::Error::ChannelOpenFailure(why)) => {
                                report.problem(explain_refusal(&target, why));
                            }
                            // The whole connection ended, and the session says so.
                            Err(_) => {}
                        }
                    });
                }
                Err(_) => tokio::time::sleep(ACCEPT_PAUSE).await,
            },
            Some(_) = connections.join_next() => {}
        }
    }
}

async fn listen_on_device(
    id: u64,
    forward: Forward,
    handle: Arc<Handle<Client>>,
    ports: DevicePorts,
    report: Report,
) {
    // As RFC 4254 has them: every address, or only the device itself.
    let address = if forward.shared { "" } else { "localhost" };
    report.state(ForwardState::Starting);
    let (sender, mut incoming) = mpsc::unbounded_channel();
    // First, because the device may connect as soon as it has agreed.
    ports.add(DevicePort {
        id,
        address,
        port: forward.port,
        incoming: sender,
    });
    let asked = handle.tcpip_forward(address, forward.port.into());
    let failure = match timeout(REPLY_TIMEOUT, asked).await {
        // It only names the port if it chose it.
        Ok(Ok(chosen)) => match (forward.port, u16::try_from(chosen)) {
            (0, Ok(0) | Err(_)) => Some("The device did not say which port it opened.".into()),
            (0, Ok(port)) => {
                ports.set_port(id, port);
                report.state(ForwardState::Listening { port });
                None
            }
            (port, _) => {
                report.state(ForwardState::Listening { port });
                None
            }
        },
        Ok(Err(russh::Error::RequestDenied)) => Some(match forward.port {
            0 => "The device refused. It may not allow port forwarding.".into(),
            port => format!(
                "The device refused to open port {port}. It may be in use there, or port \
                 forwarding may be off."
            ),
        }),
        // The whole connection ended, and the session says so.
        Ok(Err(_)) => return,
        Err(_) => Some("The device did not answer. It may not support port forwarding.".into()),
    };
    if let Some(why) = failure {
        ports.remove(id);
        report.state(ForwardState::Failed(why));
        return;
    }
    let mut connections = JoinSet::new();
    loop {
        tokio::select! {
            Some(Incoming { channel, reply }) = incoming.recv() => {
                let (target, report) = (forward.target.clone(), report.clone());
                connections.spawn(async move {
                    let connecting = TcpStream::connect((&*target.host, target.port));
                    let connected = timeout(CONNECT_TIMEOUT, connecting).await;
                    match connected.unwrap_or_else(|_| Err(ErrorKind::TimedOut.into())) {
                        Ok(stream) => {
                            reply.accept().await;
                            carry(channel, stream, &report).await;
                        }
                        Err(_) => {
                            reply.reject(ChannelOpenFailure::ConnectFailed).await;
                            let why = format!("This computer could not connect to {target}.");
                            report.problem(why);
                        }
                    }
                });
            }
            Some(_) = connections.join_next() => {}
        }
    }
}

/// Passes everything on in both directions until both are done or one breaks.
async fn carry(channel: Channel<Msg>, stream: TcpStream, report: &Report) {
    let _counted = report.connected();
    // The other end already decided how to split up its data.
    let _ = stream.set_nodelay(true);
    let (mut from_channel, to_channel) = channel.split();
    let to_channel = ClosedOnDrop(Some(to_channel));
    let Some(channel) = &to_channel.0 else { return };
    let (mut from_stream, mut to_stream) = stream.into_split();
    let channel_done = Notify::new();
    let coming_in = async {
        while let Some(message) = from_channel.wait().await {
            match message {
                ChannelMsg::Data { data } => {
                    if to_stream.write_all(&data).await.is_err() {
                        return;
                    }
                }
                ChannelMsg::Eof => {
                    // The other direction can go on.
                    let _ = to_stream.shutdown().await;
                    channel_done.notify_one();
                }
                ChannelMsg::Close => return,
                _ => {}
            }
        }
    };
    let going_out = async {
        // It waits for the channel's window. Sending more than that would hold up the terminal.
        let mut writer = channel.make_writer();
        let copied = tokio::io::copy(&mut from_stream, &mut writer).await;
        if copied.is_ok() && channel.eof().await.is_ok() {
            channel_done.notified().await;
        }
    };
    tokio::select! {
        () = coming_in => {}
        () = going_out => {}
    }
}

/// Closes the channel also when its task is stopped. russh doesn't do that by itself, and the
/// device would keep its side open.
struct ClosedOnDrop(Option<ChannelWriteHalf<Msg>>);

impl Drop for ClosedOnDrop {
    fn drop(&mut self) {
        if let Some(channel) = self.0.take()
            && let Ok(runtime) = runtime::handle()
        {
            runtime.spawn(async move { channel.close().await });
        }
    }
}

/// The ports that the device listens on for us. russh's side looks up who a connection is for.
#[derive(Clone, Default)]
pub(super) struct DevicePorts(Arc<Mutex<Vec<DevicePort>>>);

struct DevicePort {
    id: u64,
    address: &'static str,
    /// 0 until the device has chosen one.
    port: u16,
    incoming: mpsc::UnboundedSender<Incoming>,
}

struct Incoming {
    channel: Channel<Msg>,
    reply: ChannelOpenHandle,
}

impl DevicePorts {
    /// Nobody holds this for longer than a look at the list.
    fn lock(&self) -> MutexGuard<'_, Vec<DevicePort>> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn add(&self, port: DevicePort) {
        self.lock().push(port);
    }

    fn set_port(&self, id: u64, port: u16) {
        for known in self.lock().iter_mut().filter(|known| known.id == id) {
            known.port = port;
        }
    }

    fn remove(&self, id: u64) -> Option<(&'static str, u16)> {
        let mut ports = self.lock();
        let index = ports.iter().position(|known| known.id == id)?;
        let removed = ports.swap_remove(index);
        Some((removed.address, removed.port))
    }

    /// A connection that no forward asked for is refused, because dropping `reply` does that.
    /// Devices name the address in different ways, so only the port counts.
    pub(super) fn connected(&self, port: u32, channel: Channel<Msg>, reply: ChannelOpenHandle) {
        let ports = self.lock();
        let wanted = |known: &&DevicePort| known.port != 0 && u32::from(known.port) == port;
        if let Some(known) = ports.iter().find(wanted) {
            let _ = known.incoming.send(Incoming { channel, reply });
        }
    }
}

/// Keeps a forward's progress and tells the session about changes.
#[derive(Clone)]
struct Report(Arc<Reported>);

struct Reported {
    id: u64,
    progress: Mutex<ForwardProgress>,
    /// `None` once it is stopped.
    reports: Mutex<Option<ForwardReports>>,
}

impl Report {
    fn new(id: u64, reports: ForwardReports) -> Self {
        Self(Arc::new(Reported {
            id,
            progress: Mutex::default(),
            reports: Mutex::new(Some(reports)),
        }))
    }

    fn change(&self, change: impl FnOnce(&mut ForwardProgress)) {
        let mut progress = (self.0.progress.lock()).unwrap_or_else(PoisonError::into_inner);
        change(&mut progress);
        // Under the lock, so that the newest one is also the last one to arrive.
        if let Some(reports) = &*self.reports() {
            let _ = reports.send((self.0.id, progress.clone()));
        }
    }

    fn reports(&self) -> MutexGuard<'_, Option<ForwardReports>> {
        (self.0.reports.lock()).unwrap_or_else(PoisonError::into_inner)
    }

    fn stop(&self) {
        *self.reports() = None;
    }

    fn state(&self, state: ForwardState) {
        self.change(|progress| progress.state = state);
    }

    fn problem(&self, why: String) {
        self.change(|progress| progress.problem = Some(why));
    }

    /// Counts a connection until the result is dropped.
    fn connected(&self) -> Counted {
        self.change(|progress| {
            progress.connections += 1;
            progress.problem = None;
        });
        Counted(self.clone())
    }
}

struct Counted(Report);

impl Drop for Counted {
    fn drop(&mut self) {
        self.0.change(|progress| progress.connections -= 1);
    }
}

fn explain_port(port: u16, error: &io::Error) -> String {
    match error.kind() {
        ErrorKind::AddrInUse => {
            format!("Port {port} is already in use on this computer. Choose another one.")
        }
        ErrorKind::PermissionDenied => {
            format!("This computer doesn't allow port {port}. Choose another one above 1023.")
        }
        _ => format!("Port {port} could not be opened on this computer: {error}"),
    }
}

fn explain_refusal(target: &ForwardTarget, why: ChannelOpenFailure) -> String {
    match why {
        ChannelOpenFailure::ConnectFailed => format!("The device could not connect to {target}."),
        ChannelOpenFailure::AdministrativelyProhibited => {
            format!("The device doesn't allow forwarding to {target}.")
        }
        ChannelOpenFailure::UnknownChannelType => "The device can't forward ports.".into(),
        ChannelOpenFailure::ResourceShortage => {
            "The device has too many connections open already.".into()
        }
        ChannelOpenFailure::Other { code, .. } => {
            format!("The device refused the connection to {target}, with code {code}.")
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn targets_need_a_host_and_a_port() {
        for (text, host, port) in [
            ("device:443", "device", 443),
            ("[2001:db8::1]:80", "2001:db8::1", 80),
        ] {
            let target: ForwardTarget = text.parse().unwrap();
            assert_eq!((&*target.host, target.port), (host, port));
            assert_eq!(target.to_string(), text);
        }
        for text in [
            "",
            "device",
            "device:",
            "device:0",
            ":443",
            "2001:db8::1",
            "a b:1",
        ] {
            let target = text.parse::<ForwardTarget>();
            assert_eq!(target, Err(InvalidForwardTarget), "{text:?}");
        }
    }
}
