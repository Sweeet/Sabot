//! A small SSH server that plays a device.

#![allow(dead_code)] // Each test file uses a different part.

use std::borrow::Cow;
use std::collections::HashMap;
use std::net::SocketAddr;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use russh::client::GexParams;
use russh::kex::dh::groups::{DH_GROUP1, DH_GROUP14, DhGroup};
use russh::keys::ssh_key::private::{Ed25519Keypair, KeypairData, RsaKeypair};
use russh::keys::{Algorithm, EcdsaCurve, PrivateKey, PublicKey};
use russh::server::{
    Auth, ChannelOpenHandle, Config, Handler, Msg, PublicKeyOffer, Response, Session,
    VerifiedPublicKey,
};
use russh::{Channel, ChannelId, ChannelOpenFailure, MethodKind, MethodSet, Pty};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::{Notify, watch};
use tokio::task::JoinHandle;

use crate::file_server::{self, FileSupport};

pub const USER: &str = "admin";
pub const PASSWORD: &str = "correct horse";
pub const CODE: &str = "123456";

#[derive(Clone, Debug)]
pub struct Device {
    pub keys: Vec<PrivateKey>,
    pub methods: Vec<MethodKind>,
    /// The keys that let a user in.
    pub accepts: Vec<PublicKey>,
    /// Hangs up after this many refused keys.
    pub patience: usize,
    pub banner: Option<&'static str>,
    /// After its questions are answered or it has seen a key, it also wants the password.
    pub two_steps: bool,
    /// Lets everyone in, and leaves any login to the terminal, as TL1 devices do.
    pub no_login: bool,
    /// Prints without end once the shell starts.
    pub flood: bool,
    /// Answers TL1 commands, and accepts only [`PASSWORD`].
    pub tl1: bool,
    /// Answers a group exchange with a group of 1024 bits, whatever it is asked for.
    pub small_group: bool,
    /// Connects to other places for the client, and listens for it.
    pub forwards: bool,
    pub preferred: russh::Preferred,
    pub files: FileSupport,
}

impl Default for Device {
    fn default() -> Self {
        Self {
            keys: vec![ed25519(1)],
            methods: vec![MethodKind::Password],
            accepts: vec![],
            patience: usize::MAX,
            banner: None,
            two_steps: false,
            no_login: false,
            flood: false,
            tl1: false,
            small_group: false,
            forwards: true,
            preferred: russh::Preferred::default(),
            files: FileSupport::None,
        }
    }
}

pub fn ed25519(seed: u8) -> PrivateKey {
    let pair = Ed25519Keypair::from_seed(&[seed; 32]);
    PrivateKey::new(KeypairData::Ed25519(pair), "").unwrap()
}

pub fn ecdsa() -> PrivateKey {
    let curve = EcdsaCurve::NistP256;
    PrivateKey::random(
        &mut russh::keys::key::safe_rng(),
        Algorithm::Ecdsa { curve },
    )
    .unwrap()
}

pub fn rsa(bits: usize) -> PrivateKey {
    let pair = RsaKeypair::random(&mut russh::keys::key::safe_rng(), bits).unwrap();
    PrivateKey::new(KeypairData::Rsa(pair), "").unwrap()
}

pub fn dsa() -> PrivateKey {
    PrivateKey::random(&mut russh::keys::key::safe_rng(), Algorithm::Dsa).unwrap()
}

/// What the device saw.
#[derive(Clone, Debug, Default)]
pub struct Seen {
    pub connections: usize,
    /// How many of them have ended.
    pub ended: usize,
    pub logins: Vec<String>,
    pub typed: Vec<u8>,
    pub terminal: String,
    /// Ports that it listens on for the client.
    pub listening: Vec<u16>,
    /// Forwarded connections that are open now.
    pub forwarded: usize,
    /// How many have been opened, for a shell or anything else.
    pub channels: usize,
}

pub struct Running {
    pub address: SocketAddr,
    pub seen: watch::Receiver<Seen>,
    hang_up: Arc<Notify>,
}

impl Running {
    /// Ends all connections without a word.
    pub fn hang_up(&self) {
        self.hang_up.notify_waiters();
    }
}

impl Device {
    pub async fn start(self) -> Running {
        let listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
        let address = listener.local_addr().unwrap();
        let (sender, seen) = watch::channel(Seen::default());
        let sender = Arc::new(sender);
        let mut config = Config::default();
        config.keys = self.keys.clone();
        config.methods = MethodSet::from(&self.methods[..]);
        config.auth_rejection_time = Duration::from_millis(1);
        config.preferred = self.preferred.clone();
        let config = Arc::new(config);
        let hang_up = Arc::new(Notify::new());
        let hanging_up = hang_up.clone();
        tokio::spawn(async move {
            while let Ok((stream, _)) = listener.accept().await {
                sender.send_modify(|seen| seen.connections += 1);
                let login = Login {
                    device: self.clone(),
                    seen: sender.clone(),
                    answered: false,
                    refused_keys: 0,
                    size: Mutex::default(),
                    listeners: HashMap::new(),
                    channels: HashMap::new(),
                    shell: None,
                };
                let (config, sender) = (config.clone(), sender.clone());
                let hang_up = hanging_up.clone();
                // russh runs on after the session is dropped, so the connection is cut before it.
                let (mut stream, inside) = (stream, tokio::io::duplex(64 * 1024));
                let (inside, mut outside) = inside;
                tokio::spawn(async move {
                    tokio::select! {
                        _ = tokio::io::copy_bidirectional(&mut stream, &mut outside) => {}
                        () = hang_up.notified() => {}
                    }
                });
                tokio::spawn(async move {
                    if let Ok(session) = russh::server::run_stream(config, inside, login).await {
                        let _ = session.await;
                    }
                    sender.send_modify(|seen| seen.ended += 1);
                });
            }
        });
        Running {
            address,
            seen,
            hang_up,
        }
    }
}

struct Login {
    device: Device,
    seen: Arc<watch::Sender<Seen>>,
    /// The first step of two is done.
    answered: bool,
    refused_keys: usize,
    size: Mutex<(u32, u32)>,
    listeners: HashMap<u16, JoinHandle<()>>,
    /// Open, but not used for anything yet.
    channels: HashMap<ChannelId, Channel<Msg>>,
    shell: Option<ChannelId>,
}

impl Login {
    fn note(&self, login: String) {
        self.seen.send_modify(|seen| seen.logins.push(login));
    }

    /// Like real devices, it names all its methods again after a wrong login. russh would leave out
    /// the one that was tried.
    fn refuse(&self) -> Auth {
        Auth::Reject {
            proceed_with_methods: Some(MethodSet::from(&self.device.methods[..])),
            partial_success: false,
        }
    }

    fn questions(&self) -> Auth {
        Auth::Partial {
            name: "Lab access".into(),
            instructions: "Use your own\r\naccount.".into(),
            prompts: Cow::Borrowed(&[
                (Cow::Borrowed("Password: "), false),
                (Cow::Borrowed("Code: "), true),
            ]),
        }
    }
}

impl Handler for Login {
    type Error = russh::Error;

    async fn authentication_banner(&mut self) -> Result<Option<String>, Self::Error> {
        Ok(self.device.banner.map(Into::into))
    }

    async fn lookup_dh_gex_group(&mut self, _: &GexParams) -> Result<Option<DhGroup>, Self::Error> {
        Ok(Some(if self.device.small_group {
            DH_GROUP1
        } else {
            DH_GROUP14
        }))
    }

    async fn auth_none(&mut self, user: &str) -> Result<Auth, Self::Error> {
        self.note(format!("none {user}"));
        if self.device.no_login {
            return Ok(Auth::Accept);
        }
        Ok(self.refuse())
    }

    async fn auth_publickey_offered(
        &mut self,
        user: &str,
        offer: PublicKeyOffer<'_>,
    ) -> Result<Auth, Self::Error> {
        self.note(format!("offer {}", offer.algorithm));
        let known = |key: &PublicKey| key.key_data() == offer.public_key.key_data();
        if user == USER && self.device.accepts.iter().any(known) {
            return Ok(Auth::Accept);
        }
        self.refused_keys += 1;
        if self.refused_keys >= self.device.patience {
            return Err(russh::Error::Disconnect);
        }
        Ok(self.refuse())
    }

    async fn auth_publickey(
        &mut self,
        _: &str,
        key: VerifiedPublicKey<'_>,
    ) -> Result<Auth, Self::Error> {
        self.note(format!("signed {}", key.algorithm));
        if self.device.two_steps {
            self.answered = true;
            return Ok(Auth::Reject {
                proceed_with_methods: Some(MethodSet::from(&[MethodKind::Password][..])),
                partial_success: true,
            });
        }
        Ok(Auth::Accept)
    }

    async fn auth_password(&mut self, user: &str, password: &str) -> Result<Auth, Self::Error> {
        self.note(format!("password {user}"));
        let first_step_done = self.answered || !self.device.two_steps;
        if first_step_done && (user, password) == (USER, PASSWORD) {
            return Ok(Auth::Accept);
        }
        Ok(self.refuse())
    }

    async fn auth_keyboard_interactive<'a>(
        &'a mut self,
        user: &str,
        _: &str,
        response: Option<Response<'a>>,
    ) -> Result<Auth, Self::Error> {
        self.note(format!("questions {user}"));
        let Some(response) = response else {
            return Ok(self.questions());
        };
        let answers: Vec<_> = response.collect();
        if user != USER || answers != [PASSWORD.as_bytes(), CODE.as_bytes()] {
            return Ok(self.refuse());
        }
        if self.device.two_steps {
            self.answered = true;
            return Ok(Auth::Reject {
                proceed_with_methods: Some(MethodSet::from(&[MethodKind::Password][..])),
                partial_success: true,
            });
        }
        Ok(Auth::Accept)
    }

    async fn channel_open_session(
        &mut self,
        channel: Channel<Msg>,
        reply: ChannelOpenHandle,
        _: &mut Session,
    ) -> Result<(), Self::Error> {
        self.seen.send_modify(|seen| seen.channels += 1);
        self.channels.insert(channel.id(), channel);
        reply.accept().await;
        Ok(())
    }

    async fn channel_open_direct_tcpip(
        &mut self,
        channel: Channel<Msg>,
        host: &str,
        port: u32,
        _: &str,
        _: u32,
        reply: ChannelOpenHandle,
        _: &mut Session,
    ) -> Result<(), Self::Error> {
        if !self.device.forwards {
            // As OpenSSH does.
            (reply.reject(ChannelOpenFailure::AdministrativelyProhibited)).await;
            return Ok(());
        }
        let (target, seen) = ((host.to_owned(), port as u16), self.seen.clone());
        tokio::spawn(async move {
            match TcpStream::connect(target).await {
                Ok(stream) => {
                    reply.accept().await;
                    carry(channel, stream, &seen).await;
                }
                Err(_) => reply.reject(ChannelOpenFailure::ConnectFailed).await,
            }
        });
        Ok(())
    }

    async fn tcpip_forward(
        &mut self,
        address: &str,
        port: &mut u32,
        session: &mut Session,
    ) -> Result<bool, Self::Error> {
        if !self.device.forwards {
            return Ok(false);
        }
        let Ok(listener) = TcpListener::bind(("127.0.0.1", *port as u16)).await else {
            return Ok(false);
        };
        let listening = listener.local_addr().unwrap().port();
        *port = listening.into();
        let (handle, address) = (session.handle(), address.to_owned());
        let seen = self.seen.clone();
        let task = tokio::spawn(async move {
            while let Ok((stream, from)) = listener.accept().await {
                let opened = handle.channel_open_forwarded_tcpip(
                    address.clone(),
                    listening.into(),
                    from.ip().to_string(),
                    from.port().into(),
                );
                if let Ok(channel) = opened.await {
                    let seen = seen.clone();
                    tokio::spawn(async move { carry(channel, stream, &seen).await });
                }
            }
        });
        self.listeners.insert(listening, task);
        self.seen.send_modify(|seen| seen.listening.push(listening));
        Ok(true)
    }

    async fn cancel_tcpip_forward(
        &mut self,
        _: &str,
        port: u32,
        _: &mut Session,
    ) -> Result<bool, Self::Error> {
        let Some(task) = self.listeners.remove(&(port as u16)) else {
            return Ok(false);
        };
        task.abort();
        let _ = task.await;
        self.seen
            .send_modify(|seen| seen.listening.retain(|known| u32::from(*known) != port));
        Ok(true)
    }

    async fn pty_request(
        &mut self,
        channel: ChannelId,
        terminal: &str,
        columns: u32,
        rows: u32,
        _: u32,
        _: u32,
        _: &[(Pty, u32)],
        session: &mut Session,
    ) -> Result<(), Self::Error> {
        *self.size.lock().unwrap() = (columns, rows);
        self.seen
            .send_modify(|seen| seen.terminal = terminal.into());
        session.channel_success(channel)
    }

    async fn shell_request(
        &mut self,
        channel: ChannelId,
        session: &mut Session,
    ) -> Result<(), Self::Error> {
        self.channels.remove(&channel);
        self.shell = Some(channel);
        session.channel_success(channel)?;
        let (columns, rows) = *self.size.lock().unwrap();
        session.data(channel, format!("ready {columns}x{rows}\r\n> "))?;
        if self.device.flood {
            let handle = session.handle();
            tokio::spawn(async move {
                let line = "flood ".repeat(1000);
                while handle.data(channel, line.clone()).await.is_ok() {}
            });
        }
        Ok(())
    }

    async fn subsystem_request(
        &mut self,
        channel: ChannelId,
        name: &str,
        session: &mut Session,
    ) -> Result<(), Self::Error> {
        let FileSupport::Sftp(files) = self.device.files.clone() else {
            return session.channel_failure(channel);
        };
        assert_eq!(name, "sftp");
        session.channel_success(channel)?;
        let channel = self.channels.remove(&channel).unwrap();
        file_server::run_sftp(channel, files).await;
        Ok(())
    }

    async fn exec_request(
        &mut self,
        channel: ChannelId,
        command: &[u8],
        session: &mut Session,
    ) -> Result<(), Self::Error> {
        let files = self.device.files.clone();
        if let FileSupport::None | FileSupport::Sftp(_) = files {
            return session.channel_failure(channel);
        }
        session.channel_success(channel)?;
        let channel = self.channels.remove(&channel).unwrap();
        let command = command.to_vec();
        match files {
            FileSupport::Commands(folder) => {
                tokio::spawn(file_server::run_command(channel, folder, command));
            }
            FileSupport::OnlyScp(flash) => {
                tokio::spawn(file_server::run_only_scp(channel, flash, command));
            }
            _ => unreachable!(),
        }
        Ok(())
    }

    async fn window_change_request(
        &mut self,
        channel: ChannelId,
        columns: u32,
        rows: u32,
        _: u32,
        _: u32,
        session: &mut Session,
    ) -> Result<(), Self::Error> {
        session.data(channel, format!("now {columns}x{rows}\r\n"))
    }

    /// Echoes. `x` ends the shell with code 3, and `q` ends it without a code.
    async fn data(
        &mut self,
        channel: ChannelId,
        data: &[u8],
        session: &mut Session,
    ) -> Result<(), Self::Error> {
        // Files have a reader of their own, and `carry` passes on what is forwarded.
        if self.shell != Some(channel) {
            return Ok(());
        }
        self.seen
            .send_modify(|seen| seen.typed.extend_from_slice(data));
        match data {
            b"x" => {
                session.exit_status_request(channel, 3)?;
                session.close(channel)
            }
            b"q" => session.close(channel),
            data if self.device.tl1 && data.ends_with(b";") => {
                let command = String::from_utf8_lossy(data).into_owned();
                let code = match command.ends_with(&format!("::{PASSWORD};")) {
                    true => "COMPLD",
                    false => "DENY\r\n   PICC\r\n   /* Wrong password */",
                };
                let tag = command.split(':').nth(3).unwrap_or_default();
                let header = "\r\n\n   NODE 27-01-01 00:00:00\r\n";
                session.data(
                    channel,
                    format!("{command}{header}M  {tag} {code}\r\n;\r\n< "),
                )
            }
            data => session.data(channel, data.to_vec()),
        }
    }
}

async fn carry(channel: Channel<Msg>, mut stream: TcpStream, seen: &watch::Sender<Seen>) {
    seen.send_modify(|seen| seen.forwarded += 1);
    let _ = tokio::io::copy_bidirectional(&mut channel.into_stream(), &mut stream).await;
    seen.send_modify(|seen| seen.forwarded -= 1);
}
