//! Jump hosts: SSH connections that carry the connections to other devices.
//!
//! Sessions through the same jump host share one connection to it. It closes after the last of
//! them, because each of their streams holds on to it.

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, PoisonError, Weak};
use std::time::Duration;

use russh::ChannelOpenFailure;
use tokio::sync::mpsc;
use tokio::time::timeout;

use super::{Connection, Result, Ssh, say_goodbye};
use crate::dial::log;
use crate::stream::{Jumped, Stream};
use crate::{CloseReason, Event, runtime};

/// For a jump host to reach the next device. It may try several addresses.
const REACH_TIMEOUT: Duration = Duration::from_secs(60);

/// An SSH device that leads to another one. Its [`Ssh::jump`] can lead through yet another.
#[derive(Clone, Debug)]
pub struct JumpHost {
    /// The caller's own name for it. It comes back with questions.
    pub id: String,
    /// What messages call it.
    pub name: String,
    pub ssh: Ssh,
}

impl JumpHost {
    /// Whether one connection can serve both. Settings that only matter while connecting don't
    /// count, so that changing them doesn't ask for another login.
    fn is_same(&self, other: &Self) -> bool {
        let (ours, theirs) = (&self.ssh, &other.ssh);
        ours.address == theirs.address
            && ours.known_hosts == theirs.known_hosts
            && ours.settings.key == theirs.settings.key
            && match (&ours.jump, &theirs.jump) {
                (None, None) => true,
                (Some(ours), Some(theirs)) => ours.is_same(theirs),
                _ => false,
            }
    }
}

/// An open connection to a jump host.
pub(crate) struct Hop {
    name: String,
    /// Taken only when this is dropped.
    connection: Option<Connection>,
    /// The one before it on the way.
    before: Option<Arc<Hop>>,
}

/// One jump host, for everyone who wants to go through it.
struct Shared {
    jump: JumpHost,
    /// Locked while somebody logs in to it, so that the others wait instead of logging in too.
    state: tokio::sync::Mutex<State>,
    /// How many logins have failed.
    failures: AtomicU64,
}

#[derive(Default)]
struct State {
    hop: Weak<Hop>,
    /// Why the last one did.
    failure: Option<CloseReason>,
}

static JUMP_HOSTS: Mutex<Vec<Arc<Shared>>> = Mutex::new(vec![]);

fn shared(jump: &JumpHost) -> Arc<Shared> {
    let mut all = JUMP_HOSTS.lock().unwrap_or_else(PoisonError::into_inner);
    if let Some(shared) = all.iter().find(|shared| shared.jump.is_same(jump)) {
        return shared.clone();
    }
    // Forgets the ones that nobody uses or waits for.
    all.retain(|shared| {
        let in_use = |state: tokio::sync::MutexGuard<State>| state.hop.strong_count() > 0;
        Arc::strong_count(shared) > 1 || shared.state.try_lock().is_ok_and(in_use)
    });
    let new = Arc::new(Shared {
        jump: jump.clone(),
        state: tokio::sync::Mutex::default(),
        failures: AtomicU64::new(0),
    });
    all.push(new.clone());
    new
}

/// Logs in to a jump host, and to the ones before it, or joins a connection that is open already.
pub(crate) async fn open(jump: &JumpHost, events: &mpsc::Sender<Event>) -> Result<Arc<Hop>> {
    let before = match &jump.ssh.jump {
        Some(before) => Some(Box::pin(open(before, events)).await?),
        None => None,
    };
    let name = &jump.name;
    let shared = shared(jump);
    let failures = shared.failures.load(Ordering::Relaxed);
    let mut state = match shared.state.try_lock() {
        Ok(state) => state,
        Err(_) => {
            let waiting = format!("{name}: Waiting for the login in another tab");
            log(events, waiting).await;
            shared.state.lock().await
        }
    };
    if let Some(hop) = state.hop.upgrade()
        && hop.end().is_none()
    {
        log(events, format!("{name}: Using the open connection")).await;
        return Ok(hop);
    }
    // Trying a wrong password once for each waiting tab could lock the account.
    if shared.failures.load(Ordering::Relaxed) != failures
        && let Some(why) = &state.failure
    {
        return Err(why.clone());
    }
    match log_in(jump, before.as_ref(), events).await {
        Ok(connection) => {
            let hop = Arc::new(Hop {
                name: name.clone(),
                connection: Some(connection),
                before,
            });
            state.hop = Arc::downgrade(&hop);
            state.failure = None;
            Ok(hop)
        }
        // The user decided this for one tab.
        Err(CloseReason::Requested) => Err(CloseReason::Requested),
        Err(why) => {
            shared.failures.fetch_add(1, Ordering::Relaxed);
            state.failure = Some(why.clone());
            Err(why)
        }
    }
}

/// Logs in to one jump host. Everything that it asks and says comes with its name.
async fn log_in(
    jump: &JumpHost,
    before: Option<&Arc<Hop>>,
    events: &mpsc::Sender<Event>,
) -> Result<Connection> {
    let name = &jump.name;
    // russh keeps the sender for as long as the connection is open. Once nobody listens here, a
    // session that is slow to take its events can't hold up the others.
    let (sender, mut heard) = mpsc::channel(8);
    let named = |event| match event {
        Event::Log(line) => Event::Log(format!("{name}: {line}")),
        Event::Question(question, answer) => Event::JumpHostQuestion {
            id: jump.id.clone(),
            question,
            answer,
        },
        event => event,
    };
    let login = jump.ssh.log_in(before, &sender);
    tokio::pin!(login);
    let result = loop {
        tokio::select! {
            biased;
            Some(event) = heard.recv() => {
                let _ = events.send(named(event)).await;
            }
            result = &mut login => break result,
        }
    };
    while let Ok(event) = heard.try_recv() {
        let _ = events.send(named(event)).await;
    }
    let with_name = |why| format!("{name}: {why}");
    result.map_err(|reason| match before.and_then(|before| before.lost()) {
        Some(lost) => lost,
        None => match reason {
            CloseReason::Failed(why) => CloseReason::Failed(with_name(why)),
            CloseReason::Lost(why) => CloseReason::Lost(with_name(why)),
            reason => reason,
        },
    })
}

impl Hop {
    fn end(&self) -> Option<super::End> {
        self.connection.as_ref()?.ended.borrow().clone()
    }

    /// Why nothing gets through any more, if the connection to this jump host or to one before it
    /// has ended. Everything behind it ends with it.
    pub(crate) fn lost(&self) -> Option<CloseReason> {
        if let Some(lost) = self.before.as_ref().and_then(|before| before.lost()) {
            return Some(lost);
        }
        self.end().map(|_| {
            CloseReason::Lost(format!(
                "The connection to the jump host {} was lost\nCheck your network or VPN, then \
                 reconnect.",
                self.name
            ))
        })
    }

    /// Lets the jump host connect to a device. It also looks up the device's name.
    pub(crate) async fn reach(
        self: &Arc<Self>,
        host: &str,
        port: u16,
        events: &mpsc::Sender<Event>,
    ) -> Result<Stream> {
        let name = &self.name;
        log(events, format!("{name}: Connecting to {host} port {port}")).await;
        let Some(connection) = &self.connection else {
            return Err(CloseReason::Requested);
        };
        // It wants to know who connects. Nobody does, except for us.
        let opening =
            (connection.handle).channel_open_direct_tcpip(host, port.into(), "127.0.0.1", 0);
        let why = match timeout(REACH_TIMEOUT, opening).await {
            Ok(Ok(channel)) => {
                let stream = Jumped::new(channel.into_stream(), self.clone());
                return Ok(Stream::Jumped(stream));
            }
            Ok(Err(russh::Error::ChannelOpenFailure(why))) => why,
            Ok(Err(error)) => {
                log(events, format!("{name}: {error}")).await;
                // The handle can notice the end before the handler is told about it.
                let _ = timeout(super::GOODBYE_TIMEOUT, async {
                    let mut ended = connection.ended.clone();
                    let _ = ended.wait_for(Option::is_some).await;
                })
                .await;
                return Err(self.lost().unwrap_or_else(crate::dial::connection_lost));
            }
            Err(_) => {
                return Err(CloseReason::Lost(format!(
                    "{host} did not answer through {name}\nCheck the address."
                )));
            }
        };
        log(events, format!("{name}: It refused: {why:?}")).await;
        Err(match why {
            ChannelOpenFailure::ConnectFailed => CloseReason::Lost(format!(
                "The jump host {name} could not connect to {host}\nCheck the address, and that \
                 port {port} is right and turned on there."
            )),
            // Devices that are no servers often can't do this at all.
            _ => CloseReason::Failed(format!(
                "The jump host {name} does not pass on connections\nIts settings have to allow \
                 TCP forwarding, and this user has to be allowed to use it."
            )),
        })
    }
}

impl Drop for Hop {
    fn drop(&mut self) {
        // The one before it has to stay until the goodbye has gone through.
        let (connection, before) = (self.connection.take(), self.before.take());
        if let (Some(connection), Ok(runtime)) = (connection, runtime::handle()) {
            runtime.spawn(async move {
                say_goodbye(&connection.handle, connection.ended.clone()).await;
                drop(connection);
                drop(before);
            });
        }
    }
}
