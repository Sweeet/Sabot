//! What a session connects to. A new protocol is one more variant here.

use std::io;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use engine::{
    Agent, DataBits, Enter, FlowControl, IdleText, JumpHost, KnownHosts, LocalEcho, LocalShell,
    LoginKey, LogonStep, Parity, Serial, SerialSettings, Session, ShellNamed, Size, Ssh,
    SshAddress, SshSettings, StopBits, Telnet, TelnetAddress, TerminalName, Transport, Unconnected,
    create_terminal,
};

use settings::{
    Echo, EnterKey, Flow, KeyFrom, ParityBit, Protocol as SavedProtocol, SavedSession,
    SessionSettings, Sessions,
};

use crate::serial;

pub const USAGE: &str = "usage: app [--smoke-test] [program [argument...]]
       app [--smoke-test] shell [name]
       app [--smoke-test] ssh [user@]host[:port] [files] [old] [nokey | key FILE]
       app [--smoke-test] telnet host[:port] [echo|noecho] [crlf]
       app [--smoke-test] serial PORT [BAUD] [8N1] [none|hardware|software]";

// There is one of these for each tab, so its size doesn't matter.
#[allow(clippy::large_enum_variant)]
#[derive(Clone, Debug)]
pub enum Connection {
    LocalShell(LocalShell),
    ShellNamed(ShellNamed),
    /// With the ID of a saved credential.
    Ssh(Ssh, Option<String>),
    Telnet(Telnet, LocalEcho),
    Serial(Serial),
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Protocol {
    #[default]
    Ssh,
    Telnet,
    Serial,
}

/// How to connect, without the address. The starting values are the built-in Default template, and
/// a template of the user's own (task 2.11) will be another set of the same settings.
#[derive(Clone, Debug, Default)]
pub struct Settings {
    pub protocol: Protocol,
    /// The protocol's usual port if there is none. One in the address wins.
    pub port: Option<u16>,
    /// Asked for while connecting if there is none. One in the address wins.
    pub user: Option<String>,
    pub ssh: SshSettings,
    /// Open the device's files over SSH instead of a terminal.
    pub files_only: bool,
    pub local_echo: LocalEcho,
    pub enter: Enter,
    pub serial: SerialSettings,
    pub idle_text: Option<IdleText>,
    /// The ID of a saved credential. Only SSH asks for a login that it can answer.
    pub credential: Option<String>,
}

impl Settings {
    /// `address` is a port such as `COM3` for a serial connection.
    pub fn connect_to(&self, address: &str) -> Result<Connection, String> {
        // Copied addresses often have a space or a line break around them.
        let address = address.trim();
        if address.is_empty() {
            return Err(match self.protocol {
                Protocol::Serial => "Choose a port.".into(),
                _ => "Type an address.".into(),
            });
        }
        match self.protocol {
            Protocol::Ssh => {
                let mut address: SshAddress = address.parse().map_err(|_| wrong(address))?;
                if address.port == SshAddress::PORT {
                    address.port = self.port.unwrap_or(address.port);
                }
                address.user = address.user.or_else(|| self.user.clone());
                let ssh = Ssh {
                    address,
                    known_hosts: known_hosts()?,
                    settings: self.ssh.clone(),
                    agents: Agent::on_this_computer(),
                    terminal: TerminalName::default(),
                    files_only: self.files_only,
                    jump: None,
                };
                Ok(Connection::Ssh(ssh, self.credential.clone()))
            }
            Protocol::Telnet => {
                let mut address: TelnetAddress = address.parse().map_err(|_| wrong(address))?;
                if address.port == TelnetAddress::PORT {
                    address.port = self.port.unwrap_or(address.port);
                }
                let telnet = Telnet {
                    address,
                    enter: self.enter,
                    terminal: TerminalName::default(),
                    jump: None,
                };
                Ok(Connection::Telnet(telnet, self.local_echo))
            }
            Protocol::Serial => Ok(Connection::Serial(Serial {
                port: address.into(),
                settings: self.serial,
            })),
        }
    }
}

/// Without a time in the file.
pub const IDLE_MINUTES: u32 = 5;

impl From<&SessionSettings> for Settings {
    /// What isn't set has its default.
    fn from(saved: &SessionSettings) -> Self {
        let filled = |text: &Option<String>| text.clone().filter(|text| !text.is_empty());
        let usual = SerialSettings::default();
        let after = saved.idle_minutes.unwrap_or(IDLE_MINUTES);
        Self {
            protocol: match saved.protocol.unwrap_or_default() {
                SavedProtocol::Ssh => Protocol::Ssh,
                SavedProtocol::Telnet => Protocol::Telnet,
                SavedProtocol::Serial => Protocol::Serial,
            },
            port: saved.port,
            user: filled(&saved.user),
            ssh: SshSettings {
                old_algorithms: saved.old_algorithms.unwrap_or_default(),
                key: match saved.key.unwrap_or_default() {
                    KeyFrom::Agent => LoginKey::Agent,
                    KeyFrom::None => LoginKey::None,
                    KeyFrom::File => {
                        LoginKey::File(typed_path(saved.key_file.as_deref().unwrap_or("")))
                    }
                },
                ..SshSettings::default()
            },
            local_echo: match saved.local_echo.unwrap_or_default() {
                Echo::Auto => LocalEcho::Auto,
                Echo::On => LocalEcho::On,
                Echo::Off => LocalEcho::Off,
            },
            enter: match saved.enter.unwrap_or_default() {
                EnterKey::Cr => Enter::CarriageReturn,
                EnterKey::Crlf => Enter::WithLineFeed,
            },
            files_only: saved.files_only.unwrap_or_default(),
            serial: SerialSettings {
                baud_rate: saved.baud_rate.unwrap_or(usual.baud_rate),
                data_bits: match saved.data_bits {
                    Some(5) => DataBits::Five,
                    Some(6) => DataBits::Six,
                    Some(7) => DataBits::Seven,
                    Some(_) => DataBits::Eight,
                    None => usual.data_bits,
                },
                parity: match saved.parity.unwrap_or_default() {
                    ParityBit::None => Parity::None,
                    ParityBit::Even => Parity::Even,
                    ParityBit::Odd => Parity::Odd,
                },
                stop_bits: match saved.stop_bits {
                    Some(2) => StopBits::Two,
                    Some(_) => StopBits::One,
                    None => usual.stop_bits,
                },
                flow_control: match saved.flow_control.unwrap_or_default() {
                    Flow::None => FlowControl::None,
                    Flow::Hardware => FlowControl::Hardware,
                    Flow::Software => FlowControl::Software,
                },
            },
            idle_text: filled(&saved.idle_text).map(|text| IdleText {
                after: Duration::from_secs(u64::from(after) * 60),
                text: text.into_bytes(),
            }),
            credential: filled(&saved.credential),
        }
    }
}

/// An address such as `user@host:port`, taken apart.
#[derive(Debug, PartialEq, Eq)]
pub struct AddressParts {
    pub host: String,
    pub user: Option<String>,
    /// `None` for the protocol's usual one.
    pub port: Option<u16>,
}

impl AddressParts {
    pub fn new(protocol: Protocol, address: &str) -> Result<Self, String> {
        let settings = Settings {
            protocol,
            ..Settings::default()
        };
        Ok(match settings.connect_to(address)? {
            Connection::Ssh(Ssh { address, .. }, _) => Self {
                host: address.host,
                user: address.user,
                port: Some(address.port).filter(|port| *port != SshAddress::PORT),
            },
            Connection::Telnet(Telnet { address, .. }, _) => Self {
                host: address.host,
                user: None,
                port: Some(address.port).filter(|port| *port != TelnetAddress::PORT),
            },
            _ => Self {
                host: address.trim().into(),
                user: None,
                port: None,
            },
        })
    }
}

/// `passed` has the IDs of the ones after it.
fn saved_jump_host<'a>(
    id: &'a str,
    all: &'a Sessions,
    passed: &mut Vec<&'a str>,
) -> Result<JumpHost, String> {
    let session = (all.session(id))
        .ok_or("Its jump host was deleted. Edit the session and choose another one, or none.")?;
    let name = session.name.clone();
    // Saving refuses this, so it is only a safeguard.
    if passed.contains(&id) {
        return Err(format!("The jump hosts of \"{name}\" lead back to it."));
    }
    passed.push(id);
    let settings = Settings::from(&all.settings_of(session));
    let Connection::Ssh(mut ssh, _) = settings.connect_to(&session.address)? else {
        return Err(format!(
            "\"{name}\" can't be a jump host, because it doesn't use SSH."
        ));
    };
    if let Some(next) = all.jump_host_of(session) {
        ssh.jump = Some(Arc::new(saved_jump_host(next, all, passed)?));
    }
    let id = id.into();
    Ok(JumpHost { id, name, ssh })
}

fn wrong(address: &str) -> String {
    format!("\"{address}\" is not an address.")
}

impl Connection {
    /// With what the folders set for the session. Also says what to send while nobody types.
    pub fn from_saved(
        session: &SavedSession,
        all: &Sessions,
    ) -> Result<(Self, Option<IdleText>), String> {
        let settings = Settings::from(&all.settings_of(session));
        let mut connection = settings.connect_to(&session.address)?;
        if let Some(jump_host) = all.jump_host_of(session) {
            connection.go_through(jump_host, all)?;
        }
        Ok((connection, settings.idle_text))
    }

    /// Connects through a saved session, with its own settings and the ones it goes through. Only
    /// SSH and Telnet can.
    pub fn go_through(&mut self, jump_host: &str, all: &Sessions) -> Result<(), String> {
        if let Self::Ssh(Ssh { jump, .. }, _) | Self::Telnet(Telnet { jump, .. }, _) = self {
            *jump = Some(Arc::new(saved_jump_host(jump_host, all, &mut vec![])?));
        }
        Ok(())
    }

    /// The jump hosts on the way, the last one first.
    pub fn each_jump_host(&mut self, mut change: impl FnMut(&mut JumpHost)) {
        let mut next = match self {
            Self::Ssh(ssh, _) => ssh.jump.as_mut(),
            Self::Telnet(telnet, _) => telnet.jump.as_mut(),
            _ => None,
        };
        while let Some(jump) = next {
            let jump = Arc::make_mut(jump);
            change(jump);
            next = jump.ssh.jump.as_mut();
        }
    }

    /// Where the keys of the SSH devices on the way are.
    pub fn known_hosts(&self) -> Option<&KnownHosts> {
        match self {
            Self::Ssh(ssh, _) => Some(&ssh.known_hosts),
            Self::Telnet(telnet, _) => Some(&telnet.jump.as_ref()?.ssh.known_hosts),
            _ => None,
        }
    }

    /// Reads the command line, without the options.
    pub fn from_args(args: Vec<String>) -> Result<Self, String> {
        let mut args = args.into_iter();
        let mut program = args.next();
        if program.as_deref() == Some("ssh") {
            return ssh_from_args(args);
        }
        if program.as_deref() == Some("telnet") {
            return telnet_from_args(args);
        }
        if program.as_deref() == Some("serial") {
            return serial::parse(args)
                .map(Self::Serial)
                .map_err(|error| format!("{error}\n{USAGE}"));
        }
        if program.as_deref() == Some("shell") {
            // Joined, so that `app shell windows powershell` needs no quotes.
            let name = args.by_ref().collect::<Vec<_>>().join(" ");
            if !name.is_empty() {
                return Ok(Self::ShellNamed(ShellNamed(name)));
            }
            program = None;
        }
        // Without a program, the user's own shell.
        Ok(Self::LocalShell(LocalShell {
            program,
            args: args.collect(),
            login: false,
        }))
    }

    /// With `waits`, it connects to nothing until [`Connection::open_again`].
    pub fn open(&self, size: Size, logon: Vec<LogonStep>, waits: bool) -> io::Result<Session> {
        let transport = match waits {
            true => Box::new(Unconnected),
            false => self.transport(),
        };
        let session = Session::open_with_logon(transport, size, create_terminal, logon)?;
        session.set_local_echo(self.local_echo());
        Ok(session)
    }

    fn local_echo(&self) -> LocalEcho {
        match self {
            Self::Telnet(_, echo) => *echo,
            _ => LocalEcho::default(),
        }
    }

    /// For a session that this opened and that has closed.
    pub fn open_again(&self, session: &Session) {
        // A saved session may have been edited since.
        session.set_local_echo(self.local_echo());
        session.connect_again(self.transport());
    }

    fn transport(&self) -> Box<dyn Transport> {
        match self.clone() {
            Self::LocalShell(shell) => Box::new(shell),
            Self::ShellNamed(shell) => Box::new(shell),
            Self::Ssh(ssh, _) => Box::new(ssh),
            Self::Telnet(telnet, _) => Box::new(telnet),
            Self::Serial(serial) => Box::new(serial),
        }
    }

    /// For the next time it is opened. Programs in a local shell are told what this terminal
    /// really is, and a serial port can't tell anyone.
    pub fn set_terminal_name(&mut self, name: &str) {
        match self {
            Self::Ssh(Ssh { terminal, .. }, _) | Self::Telnet(Telnet { terminal, .. }, _) => {
                *terminal = TerminalName(name.into());
            }
            _ => {}
        }
    }

    pub fn is_local(&self) -> bool {
        matches!(self, Self::LocalShell(_) | Self::ShellNamed(_))
    }

    pub fn is_ssh(&self) -> bool {
        matches!(self, Self::Ssh(..))
    }

    /// It shows the device's files, and there is no terminal.
    pub fn is_files_only(&self) -> bool {
        matches!(self, Self::Ssh(ssh, _) if ssh.files_only)
    }

    pub fn is_serial(&self) -> bool {
        matches!(self, Self::Serial(_))
    }

    /// What the device was told about this terminal, if it was told anything.
    pub fn terminal_name(&self) -> Option<&str> {
        match self {
            Self::LocalShell(_) | Self::ShellNamed(_) => Some("xterm-256color"),
            Self::Ssh(Ssh { terminal, .. }, _) | Self::Telnet(Telnet { terminal, .. }, _) => {
                Some(&terminal.0)
            }
            Self::Serial(_) => None,
        }
    }

    pub fn protocol(&self) -> &'static str {
        match self {
            Self::LocalShell(_) | Self::ShellNamed(_) => "Local shell",
            Self::Ssh(..) => "SSH",
            Self::Telnet(..) => "Telnet",
            Self::Serial(_) => "Serial",
        }
    }

    /// Where the device's own web page would be.
    pub fn web_page(&self) -> Option<String> {
        let host = match self {
            Self::Ssh(ssh, _) => &ssh.address.host,
            Self::Telnet(telnet, _) => &telnet.address.host,
            _ => return None,
        };
        // Nothing else belongs in a host, and it could turn into another part of the URL.
        let allowed = |char: char| char.is_alphanumeric() || "-._:".contains(char);
        if host.is_empty() || !host.chars().all(allowed) {
            return None;
        }
        Some(match host.contains(':') {
            true => format!("https://[{host}]"),
            false => format!("https://{host}"),
        })
    }

    /// What its tab is called.
    pub fn name(&self) -> String {
        let name = match self {
            Self::LocalShell(shell) => {
                let program = shell.program.as_deref().map(Path::new);
                let name = program.and_then(|program| program.file_stem());
                return name.map_or("Shell".into(), |name| name.to_string_lossy().into());
            }
            Self::ShellNamed(ShellNamed(name)) => name,
            Self::Ssh(ssh, _) => &ssh.address.host,
            Self::Telnet(telnet, _) => &telnet.address.host,
            Self::Serial(serial) if serial.port.is_empty() => "Serial",
            Self::Serial(serial) => &serial.port,
        };
        name.into()
    }

    /// The ID of the saved credential to log in with.
    pub fn credential(&self) -> Option<&str> {
        match self {
            Self::Ssh(_, credential) => credential.as_deref(),
            _ => None,
        }
    }

    /// For the next time it is opened. Only SSH sends the name by itself.
    pub fn set_user(&mut self, user: &str) {
        if let Self::Ssh(ssh, _) = self {
            ssh.address.user = Some(user.into());
        }
    }

    /// For the next time it is opened.
    pub fn allow_old_algorithms(&mut self) {
        if let Self::Ssh(ssh, _) = self {
            ssh.settings.old_algorithms = true;
        }
    }

    /// What was chosen on the command line, as settings that can be kept in a file.
    pub fn chosen(&self) -> SessionSettings {
        let yes = |is: bool| is.then_some(true);
        match self {
            Self::LocalShell(_) | Self::ShellNamed(_) => SessionSettings::default(),
            Self::Ssh(ssh, credential) => {
                let (key, key_file) = match &ssh.settings.key {
                    LoginKey::Agent => (None, None),
                    LoginKey::None => (Some(KeyFrom::None), None),
                    LoginKey::File(path) => {
                        let path = path.to_string_lossy().into_owned();
                        (Some(KeyFrom::File), Some(path))
                    }
                };
                SessionSettings {
                    protocol: Some(SavedProtocol::Ssh),
                    key,
                    key_file,
                    old_algorithms: yes(ssh.settings.old_algorithms),
                    files_only: yes(ssh.files_only),
                    credential: credential.clone(),
                    ..SessionSettings::default()
                }
            }
            Self::Telnet(telnet, echo) => SessionSettings {
                protocol: Some(SavedProtocol::Telnet),
                local_echo: match echo {
                    LocalEcho::Auto => None,
                    LocalEcho::On => Some(Echo::On),
                    LocalEcho::Off => Some(Echo::Off),
                },
                enter: (telnet.enter == Enter::WithLineFeed).then_some(EnterKey::Crlf),
                ..SessionSettings::default()
            },
            Self::Serial(Serial { settings, .. }) => SessionSettings {
                protocol: Some(SavedProtocol::Serial),
                baud_rate: Some(settings.baud_rate),
                data_bits: Some(match settings.data_bits {
                    DataBits::Five => 5,
                    DataBits::Six => 6,
                    DataBits::Seven => 7,
                    DataBits::Eight => 8,
                }),
                parity: Some(match settings.parity {
                    Parity::None => ParityBit::None,
                    Parity::Even => ParityBit::Even,
                    Parity::Odd => ParityBit::Odd,
                }),
                stop_bits: Some(match settings.stop_bits {
                    StopBits::One => 1,
                    StopBits::Two => 2,
                }),
                flow_control: Some(match settings.flow_control {
                    FlowControl::None => Flow::None,
                    FlowControl::Hardware => Flow::Hardware,
                    FlowControl::Software => Flow::Software,
                }),
                ..SessionSettings::default()
            },
        }
    }

    /// Like the address, without the user. For a local shell, its name.
    pub fn place(&self) -> String {
        let address = self.address().unwrap_or_else(|| self.name());
        match address.rsplit_once('@') {
            Some((_, place)) => place.into(),
            None => address,
        }
    }

    /// The address or port, for a connection that has one.
    pub fn address(&self) -> Option<String> {
        match self {
            Self::LocalShell(_) | Self::ShellNamed(_) => None,
            Self::Ssh(ssh, _) => Some(ssh.address.to_string()),
            Self::Telnet(telnet, _) => Some(telnet.address.to_string()),
            // Without a port, the session only lists the ones there are.
            Self::Serial(serial) => Some(serial.port.clone()).filter(|port| !port.is_empty()),
        }
    }
}

/// The address, then `files`, `old` and one choice of key, in any order.
fn ssh_from_args(mut args: impl Iterator<Item = String>) -> Result<Connection, String> {
    let address = args.next().ok_or(USAGE)?;
    let address: SshAddress = address
        .parse()
        .map_err(|error| format!("{address}: {error}"))?;
    let mut settings = SshSettings::default();
    let mut files_only = false;
    while let Some(arg) = args.next() {
        let key_chosen = settings.key != LoginKey::default();
        match arg.as_str() {
            "files" if !files_only => files_only = true,
            "old" if !settings.old_algorithms => settings.old_algorithms = true,
            "nokey" if !key_chosen => settings.key = LoginKey::None,
            "key" if !key_chosen => {
                settings.key = LoginKey::File(typed_path(&args.next().ok_or(USAGE)?));
            }
            _ => return Err(USAGE.into()),
        }
    }
    let ssh = Ssh {
        address,
        known_hosts: known_hosts()?,
        settings,
        agents: Agent::on_this_computer(),
        terminal: TerminalName::default(),
        files_only,
        jump: None,
    };
    Ok(Connection::Ssh(ssh, None))
}

/// A path as people type or copy it: with `~` for the home folder, or in the quotes that Windows
/// adds to a copied path.
pub fn typed_path(text: &str) -> PathBuf {
    let text = text.trim();
    let text = (text.strip_prefix('"'))
        .and_then(|text| text.strip_suffix('"'))
        .unwrap_or(text);
    let in_home = (text.strip_prefix("~/")).or_else(|| text.strip_prefix("~\\"));
    match (in_home, std::env::home_dir()) {
        (Some(rest), Some(home)) => home.join(rest),
        _ => text.into(),
    }
}

/// The address, then `echo` or `noecho` and `crlf` in any order. A device that negotiates needs
/// neither of the first two.
fn telnet_from_args(mut args: impl Iterator<Item = String>) -> Result<Connection, String> {
    let address = args.next().ok_or(USAGE)?;
    let mut telnet = Telnet {
        address: address
            .parse()
            .map_err(|error| format!("{address}: {error}"))?,
        enter: Enter::default(),
        terminal: TerminalName::default(),
        jump: None,
    };
    let mut echo = LocalEcho::default();
    for arg in args {
        match arg.as_str() {
            "echo" => echo = LocalEcho::On,
            "noecho" => echo = LocalEcho::Off,
            "crlf" => telnet.enter = Enter::WithLineFeed,
            _ => return Err(USAGE.into()),
        }
    }
    Ok(Connection::Telnet(telnet, echo))
}

fn known_hosts() -> Result<KnownHosts, &'static str> {
    let folder = settings::folder().ok_or("Could not find the settings folder.")?;
    Ok(KnownHosts {
        ours: folder.join("known_hosts"),
        openssh: std::env::home_dir().map(|home| home.join(".ssh").join("known_hosts")),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(line: &str) -> Result<Connection, String> {
        Connection::from_args(line.split_whitespace().map(Into::into).collect())
    }

    #[test]
    fn the_address_wins_over_the_settings() {
        let settings = Settings {
            port: Some(2222),
            user: Some("admin".into()),
            ..Settings::default()
        };
        for (address, expected) in [
            (" 192.0.2.1\n", "admin@192.0.2.1:2222"),
            ("ops@device:830", "ops@device:830"),
            ("2001:db8::1", "admin@[2001:db8::1]:2222"),
        ] {
            let connection = settings.connect_to(address).unwrap();
            assert_eq!(connection.address().unwrap(), expected);
            let place = expected.split_once('@').unwrap().1;
            assert_eq!(connection.place(), place);
        }
        for address in ["", "  ", "a b"] {
            assert!(settings.connect_to(address).is_err(), "{address:?}");
        }

        let telnet = Settings {
            protocol: Protocol::Telnet,
            port: Some(3083),
            ..Settings::default()
        };
        let connection = telnet.connect_to("device").unwrap();
        assert_eq!(connection.address().unwrap(), "device:3083");
        assert_eq!(connection.name(), "device");
    }

    #[test]
    fn a_command_line_can_be_kept_as_settings() {
        for line in [
            "ssh admin@192.0.2.1:2222 old key /keys/lab",
            "ssh device files nokey",
            "telnet device:3083 echo crlf",
            "telnet device",
            "serial COM3 115200 7E2 software",
        ] {
            let before = parse(line).unwrap();
            let settings = Settings::from(&before.chosen());
            let after = settings.connect_to(&before.address().unwrap()).unwrap();
            assert_eq!(format!("{before:?}"), format!("{after:?}"), "{line}");
        }
    }

    #[test]
    fn a_folder_decides_what_a_session_leaves_out() {
        let mut all: Sessions = Sessions::default();
        all.put_folder(settings::Folder {
            id: "lab".into(),
            name: "Lab".into(),
            settings: SessionSettings {
                port: Some(2222),
                user: Some("admin".into()),
                old_algorithms: Some(true),
                idle_text: Some("\r".into()),
                ..SessionSettings::default()
            },
            ..settings::Folder::default()
        });
        let mut session = SavedSession {
            address: "device".into(),
            folder: Some("lab".into()),
            ..SavedSession::default()
        };
        let open = |session: &SavedSession| {
            let (connection, idle) = Connection::from_saved(session, &all).unwrap();
            let Connection::Ssh(ssh, _) = &connection else {
                panic!("{connection:?}");
            };
            let old = ssh.settings.old_algorithms;
            (connection.address().unwrap(), old, idle.is_some())
        };
        assert_eq!(open(&session), ("admin@device:2222".into(), true, true));
        // An empty text turns off what the folder has.
        session.settings = SessionSettings {
            user: Some(String::new()),
            port: Some(22),
            old_algorithms: Some(false),
            idle_text: Some(String::new()),
            ..SessionSettings::default()
        };
        assert_eq!(open(&session), ("device".into(), false, false));
    }

    #[test]
    fn a_pasted_address_is_taken_apart() {
        let parts = |host: &str, user: Option<&str>, port| AddressParts {
            host: host.into(),
            user: user.map(Into::into),
            port,
        };
        for (protocol, address, expected) in [
            (
                Protocol::Ssh,
                " admin@[2001:db8::1]:830 ",
                parts("2001:db8::1", Some("admin"), Some(830)),
            ),
            (Protocol::Ssh, "device:22", parts("device", None, None)),
            (
                Protocol::Telnet,
                "device:3083",
                parts("device", None, Some(3083)),
            ),
            (Protocol::Serial, " COM3", parts("COM3", None, None)),
        ] {
            assert_eq!(AddressParts::new(protocol, address).unwrap(), expected);
        }
        assert!(AddressParts::new(Protocol::Ssh, "a b").is_err());
    }

    #[test]
    fn reads_whether_old_algorithms_are_allowed() {
        for (line, old) in [
            ("ssh admin@device", false),
            ("ssh admin@device:22 old", true),
        ] {
            let Ok(Connection::Ssh(ssh, _)) = parse(line) else {
                panic!("{line} was not understood");
            };
            assert_eq!(ssh.settings.old_algorithms, old, "{line}");
        }
        for line in ["ssh", "ssh device new", "ssh device old old"] {
            assert!(parse(line).is_err(), "{line}");
        }
    }

    #[test]
    fn reads_which_key_to_use() {
        for (line, key) in [
            ("ssh device", LoginKey::Agent),
            ("ssh device nokey", LoginKey::None),
            ("ssh device key a.ppk old", LoginKey::File("a.ppk".into())),
        ] {
            let Ok(Connection::Ssh(ssh, _)) = parse(line) else {
                panic!("{line} was not understood");
            };
            assert_eq!(ssh.settings.key, key, "{line}");
        }
        for line in ["ssh device key", "ssh device nokey key a"] {
            assert!(parse(line).is_err(), "{line}");
        }
    }

    #[test]
    fn reads_whether_only_the_files_are_wanted() {
        assert!(!parse("ssh device").unwrap().is_files_only());
        assert!(parse("ssh device files").unwrap().is_files_only());
        assert!(parse("ssh device old files nokey").unwrap().is_files_only());
        assert!(parse("ssh device files files").is_err());
    }

    #[test]
    fn paths_can_be_pasted() {
        assert_eq!(
            typed_path(" \"C:\\my keys\\a.ppk\" "),
            Path::new("C:\\my keys\\a.ppk")
        );
        let home = std::env::home_dir().unwrap();
        assert_eq!(typed_path("~/.ssh/id"), home.join(".ssh/id"));
    }

    #[test]
    fn reads_telnet_choices() {
        for (line, address, enter, echo) in [
            (
                "telnet device",
                "device",
                Enter::CarriageReturn,
                LocalEcho::Auto,
            ),
            (
                "telnet [::1]:3083 crlf echo",
                "[::1]:3083",
                Enter::WithLineFeed,
                LocalEcho::On,
            ),
            (
                "telnet device:23 noecho",
                "device",
                Enter::CarriageReturn,
                LocalEcho::Off,
            ),
        ] {
            let Ok(Connection::Telnet(telnet, chosen)) = parse(line) else {
                panic!("{line} was not understood");
            };
            assert_eq!(telnet.address.to_string(), address);
            assert_eq!((telnet.enter, chosen), (enter, echo), "{line}");
        }
        for line in ["telnet", "telnet device 3083", "telnet user@device"] {
            assert!(parse(line).is_err(), "{line}");
        }
    }

    #[test]
    fn the_web_page_has_only_the_host() {
        for (line, page) in [
            ("telnet 192.0.2.1:2301", "https://192.0.2.1"),
            ("telnet [2001:db8::1]:23", "https://[2001:db8::1]"),
        ] {
            assert_eq!(parse(line).unwrap().web_page().unwrap(), page, "{line}");
        }
    }
}
