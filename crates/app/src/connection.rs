//! What a session connects to. A new protocol is one more variant here.

use std::io;
use std::path::{Path, PathBuf};
use std::time::Duration;

use engine::{
    Agent, DataBits, Enter, FlowControl, IdleText, KnownHosts, LocalEcho, LocalShell, LoginKey,
    Parity, Serial, SerialSettings, Session, ShellNamed, Size, Ssh, SshAddress, SshSettings,
    StopBits, Telnet, TelnetAddress, TerminalName, Transport, create_terminal,
};

use settings::{
    Echo, EnterKey, Flow, KeyFrom, ParityBit, Protocol as SavedProtocol, SavedForward,
    SavedSession, SessionSettings,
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
    /// Only for SSH. The session gets them after it is opened.
    pub forwards: Vec<SavedForward>,
    pub auto_reconnect: bool,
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

/// Two ways to write the same choice: as the engine has it, and as the sessions file does.
fn other<A: PartialEq + Copy, B: Copy>(pairs: &[(A, B)], value: A) -> Option<B> {
    (pairs.iter())
        .find(|(choice, _)| *choice == value)
        .map(|(_, other)| *other)
}

fn swapped<A: Copy, B: Copy, const N: usize>(pairs: [(A, B); N]) -> [(B, A); N] {
    pairs.map(|(a, b)| (b, a))
}

const PROTOCOLS: [(Protocol, SavedProtocol); 3] = [
    (Protocol::Ssh, SavedProtocol::Ssh),
    (Protocol::Telnet, SavedProtocol::Telnet),
    (Protocol::Serial, SavedProtocol::Serial),
];
const ECHOES: [(LocalEcho, Echo); 3] = [
    (LocalEcho::Auto, Echo::Auto),
    (LocalEcho::On, Echo::On),
    (LocalEcho::Off, Echo::Off),
];
const ENTERS: [(Enter, EnterKey); 2] = [
    (Enter::CarriageReturn, EnterKey::Cr),
    (Enter::WithLineFeed, EnterKey::Crlf),
];
const DATA_BITS: [(DataBits, u8); 4] = [
    (DataBits::Five, 5),
    (DataBits::Six, 6),
    (DataBits::Seven, 7),
    (DataBits::Eight, 8),
];
const PARITIES: [(Parity, ParityBit); 3] = [
    (Parity::None, ParityBit::None),
    (Parity::Even, ParityBit::Even),
    (Parity::Odd, ParityBit::Odd),
];
const STOP_BITS: [(StopBits, u8); 2] = [(StopBits::One, 1), (StopBits::Two, 2)];
const FLOWS: [(FlowControl, Flow); 3] = [
    (FlowControl::None, Flow::None),
    (FlowControl::Hardware, Flow::Hardware),
    (FlowControl::Software, Flow::Software),
];

impl From<&SessionSettings> for Settings {
    /// What the session leaves out has its default.
    fn from(saved: &SessionSettings) -> Self {
        let default = Self::default();
        let key = match saved.key.unwrap_or_default() {
            KeyFrom::Agent => LoginKey::Agent,
            KeyFrom::None => LoginKey::None,
            KeyFrom::File => LoginKey::File(typed_path(saved.key_file.as_deref().unwrap_or(""))),
        };
        let serial = default.serial;
        let after = saved.idle_minutes.unwrap_or(IDLE_MINUTES);
        Self {
            protocol: (saved.protocol)
                .and_then(|protocol| other(&swapped(PROTOCOLS), protocol))
                .unwrap_or_default(),
            port: saved.port,
            user: saved.user.clone(),
            ssh: SshSettings {
                old_algorithms: saved.old_algorithms.unwrap_or_default(),
                key,
                ..default.ssh
            },
            files_only: saved.files_only.unwrap_or_default(),
            local_echo: (saved.local_echo)
                .and_then(|echo| other(&swapped(ECHOES), echo))
                .unwrap_or_default(),
            enter: (saved.enter)
                .and_then(|enter| other(&swapped(ENTERS), enter))
                .unwrap_or_default(),
            serial: SerialSettings {
                baud_rate: saved.baud_rate.unwrap_or(serial.baud_rate),
                data_bits: (saved.data_bits)
                    .and_then(|bits| other(&swapped(DATA_BITS), bits))
                    .unwrap_or(serial.data_bits),
                parity: (saved.parity)
                    .and_then(|parity| other(&swapped(PARITIES), parity))
                    .unwrap_or(serial.parity),
                stop_bits: (saved.stop_bits)
                    .and_then(|bits| other(&swapped(STOP_BITS), bits))
                    .unwrap_or(serial.stop_bits),
                flow_control: (saved.flow_control)
                    .and_then(|flow| other(&swapped(FLOWS), flow))
                    .unwrap_or(serial.flow_control),
            },
            idle_text: (saved.idle_text.as_ref())
                .filter(|text| !text.is_empty())
                .map(|text| IdleText {
                    after: Duration::from_secs(u64::from(after) * 60),
                    text: text.clone().into_bytes(),
                }),
            credential: saved.credential.clone(),
            forwards: saved.forwards.clone().unwrap_or_default(),
            auto_reconnect: saved.auto_reconnect.unwrap_or_default(),
        }
    }
}

impl Settings {
    /// For the sessions file. Only what differs from the default is there, and only what the
    /// protocol uses.
    pub fn to_saved(&self) -> SessionSettings {
        fn chosen<A: PartialEq + Copy, B: Copy>(pairs: &[(A, B)], value: A, usual: A) -> Option<B> {
            other(pairs, value).filter(|_| value != usual)
        }
        let default = Self::default();
        let mut saved = SessionSettings {
            protocol: chosen(&PROTOCOLS, self.protocol, default.protocol),
            idle_text: (self.idle_text.as_ref())
                .map(|idle| String::from_utf8_lossy(&idle.text).into()),
            idle_minutes: (self.idle_text.as_ref())
                .map(|idle| (idle.after.as_secs() / 60) as u32)
                .filter(|minutes| *minutes != IDLE_MINUTES),
            auto_reconnect: self.auto_reconnect.then_some(true),
            ..SessionSettings::default()
        };
        match self.protocol {
            Protocol::Ssh => {
                saved.port = self.port.filter(|port| *port != SshAddress::PORT);
                saved.user = self.user.clone();
                saved.credential = self.credential.clone();
                saved.forwards = Some(self.forwards.clone()).filter(|all| !all.is_empty());
                saved.files_only = self.files_only.then_some(true);
                saved.old_algorithms = self.ssh.old_algorithms.then_some(true);
                (saved.key, saved.key_file) = match &self.ssh.key {
                    LoginKey::Agent => (None, None),
                    LoginKey::None => (Some(KeyFrom::None), None),
                    LoginKey::File(path) => (
                        Some(KeyFrom::File),
                        Some(path.to_string_lossy().into_owned()),
                    ),
                };
            }
            Protocol::Telnet => {
                saved.port = self.port.filter(|port| *port != TelnetAddress::PORT);
                saved.local_echo = chosen(&ECHOES, self.local_echo, default.local_echo);
                saved.enter = chosen(&ENTERS, self.enter, default.enter);
            }
            Protocol::Serial => {
                let (serial, usual) = (self.serial, default.serial);
                saved.baud_rate =
                    Some(serial.baud_rate).filter(|baud_rate| *baud_rate != usual.baud_rate);
                saved.data_bits = chosen(&DATA_BITS, serial.data_bits, usual.data_bits);
                saved.parity = chosen(&PARITIES, serial.parity, usual.parity);
                saved.stop_bits = chosen(&STOP_BITS, serial.stop_bits, usual.stop_bits);
                saved.flow_control = chosen(&FLOWS, serial.flow_control, usual.flow_control);
            }
        }
        saved
    }

    /// Moves the user and port in an address such as `user@host:port` into the settings, and
    /// returns the rest.
    pub fn take_from_address(&mut self, address: &str) -> Result<String, String> {
        match self.connect_to(address)? {
            Connection::Ssh(ssh, _) => {
                self.port = Some(ssh.address.port);
                self.user = ssh.address.user;
                Ok(ssh.address.host)
            }
            Connection::Telnet(telnet, _) => {
                self.port = Some(telnet.address.port);
                Ok(telnet.address.host)
            }
            _ => Ok(address.trim().into()),
        }
    }
}

fn wrong(address: &str) -> String {
    format!("\"{address}\" is not an address.")
}

impl Connection {
    /// Also says what to send while nobody types.
    pub fn from_saved(session: &SavedSession) -> Result<(Self, Option<IdleText>), String> {
        let settings = Settings::from(&session.settings);
        Ok((settings.connect_to(&session.address)?, settings.idle_text))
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

    pub fn open(&self, size: Size) -> io::Result<Session> {
        let session = Session::open(self.transport(), size, create_terminal)?;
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
    fn saved_settings_come_back_the_same() {
        let idle_text = Some(IdleText {
            after: Duration::from_secs(600),
            text: b"\r".into(),
        });
        let ssh = Settings {
            port: Some(2222),
            user: Some("admin".into()),
            ssh: SshSettings {
                old_algorithms: true,
                key: LoginKey::File("/keys/a.ppk".into()),
                ..SshSettings::default()
            },
            files_only: true,
            idle_text,
            credential: Some("a1b2".into()),
            auto_reconnect: true,
            ..Settings::default()
        };
        let telnet = Settings {
            protocol: Protocol::Telnet,
            port: Some(3083),
            local_echo: LocalEcho::On,
            enter: Enter::WithLineFeed,
            ..Settings::default()
        };
        let serial = Settings {
            protocol: Protocol::Serial,
            serial: SerialSettings {
                baud_rate: 115_200,
                data_bits: DataBits::Seven,
                parity: Parity::Even,
                stop_bits: StopBits::Two,
                flow_control: FlowControl::Software,
            },
            ..Settings::default()
        };
        for settings in [ssh, telnet, serial, Settings::default()] {
            let back = Settings::from(&settings.to_saved());
            assert_eq!(format!("{back:?}"), format!("{settings:?}"));
        }
        // What is usual is left out, so that a folder can decide it later.
        assert_eq!(Settings::default().to_saved(), SessionSettings::default());
    }

    #[test]
    fn a_pasted_address_fills_the_other_fields() {
        let mut settings = Settings {
            user: Some("ops".into()),
            ..Settings::default()
        };
        let host = settings
            .take_from_address(" admin@[2001:db8::1]:830 ")
            .unwrap();
        assert_eq!(host, "2001:db8::1");
        assert_eq!(settings.user.as_deref(), Some("admin"));
        assert_eq!(settings.port, Some(830));
        // The usual port isn't written down.
        settings.take_from_address("device").unwrap();
        assert_eq!(settings.to_saved().port, Some(830));
        settings.port = None;
        settings.take_from_address("device:22").unwrap();
        assert_eq!(settings.to_saved().port, None);
        assert!(settings.take_from_address("a b").is_err());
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
