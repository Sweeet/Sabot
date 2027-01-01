//! How a port forward is written in the sessions file: `8443 to 192.0.2.1:443`.

use std::fmt;
use std::str::FromStr;

use serde::{Deserialize, Serialize};

/// A port that leads to an address on the other side of an SSH connection.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct SavedForward {
    /// The device listens, instead of this computer.
    pub on_device: bool,
    /// Other computers can use it too.
    pub shared: bool,
    /// Any free port if there is none.
    pub port: Option<u16>,
    /// `host:port`.
    pub target: String,
}

const SHAPE: &str = "a forward is written like \"8443 to 192.0.2.1:443\"";

impl FromStr for SavedForward {
    type Err = &'static str;

    fn from_str(text: &str) -> Result<Self, &'static str> {
        let (from, target) = text.split_once(" to ").ok_or(SHAPE)?;
        let mut words = from.split_whitespace().peekable();
        let on_device = words.next_if_eq(&"device").is_some();
        let shared = words.next_if_eq(&"shared").is_some();
        let port = match words.next().ok_or(SHAPE)? {
            "any" => None,
            port => Some(port_number(port).ok_or(SHAPE)?),
        };
        let target = target.trim();
        let (host, target_port) = target.rsplit_once(':').ok_or(SHAPE)?;
        let allowed = |c: char| c.is_alphanumeric() || "-._:%".contains(c);
        let (name, bracketed) = match host.strip_prefix('[').and_then(|h| h.strip_suffix(']')) {
            Some(name) => (name, true),
            None => (host, false),
        };
        let valid_host = !name.is_empty()
            && name.chars().all(allowed)
            // Without brackets, it isn't clear where an IPv6 address ends.
            && (bracketed || !name.contains(':'));
        if words.next().is_some() || !valid_host || port_number(target_port).is_none() {
            return Err(SHAPE);
        }
        Ok(Self {
            on_device,
            shared,
            port,
            target: target.into(),
        })
    }
}

fn port_number(text: &str) -> Option<u16> {
    text.parse().ok().filter(|port| *port != 0)
}

impl fmt::Display for SavedForward {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if self.on_device {
            f.write_str("device ")?;
        }
        if self.shared {
            f.write_str("shared ")?;
        }
        match self.port {
            Some(port) => write!(f, "{port}")?,
            None => f.write_str("any")?,
        }
        write!(f, " to {}", self.target)
    }
}

impl TryFrom<String> for SavedForward {
    type Error = &'static str;

    fn try_from(text: String) -> Result<Self, &'static str> {
        text.parse()
    }
}

impl From<SavedForward> for String {
    fn from(forward: SavedForward) -> Self {
        forward.to_string()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_what_it_writes() {
        for text in [
            "8443 to 192.0.2.1:443",
            "any to web.example:80",
            "shared 8080 to [2001:db8::1]:80",
            "device 9000 to localhost:3000",
            "device shared any to 127.0.0.1:22",
        ] {
            assert_eq!(text.parse::<SavedForward>().unwrap().to_string(), text);
        }
        for text in [
            "",
            "8443",
            "8443 to 192.0.2.1",
            "0 to 192.0.2.1:443",
            "8443 to 192.0.2.1:0",
            "8443 to 2001:db8::1:443",
            "8443 to :443",
            "8443 to a b:443",
            "8443 9 to a:443",
            "shared device 8443 to a:443",
            "70000 to a:443",
        ] {
            assert!(text.parse::<SavedForward>().is_err(), "{text:?}");
        }
    }
}
