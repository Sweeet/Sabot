//! What a session connects to. A new protocol is one more variant here.

use std::io;

use engine::{
    Enter, KnownHosts, LocalEcho, LocalShell, Serial, Session, ShellNamed, Size, Ssh, SshAddress,
    SshSettings, Telnet, create_terminal,
};

use crate::serial;

pub const USAGE: &str = "usage: app [--smoke-test] [program [argument...]]
       app [--smoke-test] shell [name]
       app [--smoke-test] ssh [user@]host[:port] [old]
       app [--smoke-test] telnet host[:port] [echo|noecho] [crlf]
       app [--smoke-test] serial PORT [BAUD] [8N1] [none|hardware|software]";

#[derive(Clone, Debug)]
pub enum Connection {
    LocalShell(LocalShell),
    ShellNamed(ShellNamed),
    Ssh(Ssh),
    Telnet(Telnet, LocalEcho),
    Serial(Serial),
}

impl Connection {
    /// Reads the command line, without the options.
    pub fn from_args(args: Vec<String>) -> Result<Self, String> {
        let mut args = args.into_iter();
        let mut program = args.next();
        if program.as_deref() == Some("ssh") {
            let address = args.next().ok_or(USAGE)?;
            let old_algorithms = match (args.next().as_deref(), args.next()) {
                (None, _) => false,
                (Some("old"), None) => true,
                _ => return Err(USAGE.into()),
            };
            let address: SshAddress = address
                .parse()
                .map_err(|error| format!("{address}: {error}"))?;
            let known_hosts = known_hosts().ok_or("could not find the settings folder")?;
            return Ok(Self::Ssh(Ssh {
                address,
                known_hosts,
                settings: SshSettings {
                    old_algorithms,
                    ..SshSettings::default()
                },
            }));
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
        match self.clone() {
            Self::LocalShell(shell) => Session::open(shell, size, create_terminal),
            Self::ShellNamed(shell) => Session::open(shell, size, create_terminal),
            Self::Ssh(ssh) => Session::open(ssh, size, create_terminal),
            Self::Telnet(telnet, echo) => {
                let session = Session::open(telnet, size, create_terminal)?;
                session.set_local_echo(echo);
                Ok(session)
            }
            Self::Serial(serial) => Session::open(serial, size, create_terminal),
        }
    }

    /// For the next time it is opened.
    pub fn allow_old_algorithms(&mut self) {
        if let Self::Ssh(ssh) = self {
            ssh.settings.old_algorithms = true;
        }
    }

    /// The address or port, for a connection that has one.
    pub fn address(&self) -> Option<String> {
        match self {
            Self::LocalShell(_) | Self::ShellNamed(_) => None,
            Self::Ssh(ssh) => Some(ssh.address.to_string()),
            Self::Telnet(telnet, _) => Some(telnet.address.to_string()),
            // Without a port, the session only lists the ones there are.
            Self::Serial(serial) => Some(serial.port.clone()).filter(|port| !port.is_empty()),
        }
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

fn known_hosts() -> Option<KnownHosts> {
    Some(KnownHosts {
        ours: settings::folder()?.join("known_hosts"),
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
    fn reads_whether_old_algorithms_are_allowed() {
        for (line, old) in [
            ("ssh admin@device", false),
            ("ssh admin@device:22 old", true),
        ] {
            let Ok(Connection::Ssh(ssh)) = parse(line) else {
                panic!("{line} was not understood");
            };
            assert_eq!(ssh.settings.old_algorithms, old, "{line}");
        }
        for line in ["ssh", "ssh device new", "ssh device old old"] {
            assert!(parse(line).is_err(), "{line}");
        }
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
}
