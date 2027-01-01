use std::fmt;
use std::str::FromStr;

/// Where to log in: `user@host:port`. The user and port can be left out.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SshAddress {
    /// Asked for while connecting when it is missing.
    pub user: Option<String>,
    pub host: String,
    pub port: u16,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct InvalidAddress;

impl fmt::Display for InvalidAddress {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(
            "expected user@host:port, for example admin@192.0.2.1 or admin@[2001:db8::1]:22",
        )
    }
}

impl std::error::Error for InvalidAddress {}

impl SshAddress {
    /// Used when the address names none.
    pub const PORT: u16 = 22;
}

impl FromStr for SshAddress {
    type Err = InvalidAddress;

    fn from_str(text: &str) -> Result<Self, InvalidAddress> {
        // Some login systems use names with an @ in them.
        let (user, place) = match text.rsplit_once('@') {
            Some((user, place)) => (Some(user), place),
            None => (None, text),
        };
        let (host, port) = host_and_port(place, Self::PORT).ok_or(InvalidAddress)?;
        let valid_user = user.is_none_or(|user| {
            !user.is_empty() && !user.contains(|c: char| c.is_control() || c.is_whitespace())
        });
        if !valid_user {
            return Err(InvalidAddress);
        }
        Ok(Self {
            user: user.map(Into::into),
            host,
            port,
        })
    }
}

impl fmt::Display for SshAddress {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if let Some(user) = &self.user {
            write!(f, "{user}@")?;
        }
        write_place(f, &self.host, self.port, Self::PORT)
    }
}

/// Where to connect: `host:port`. The port can be left out.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TelnetAddress {
    pub host: String,
    pub port: u16,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct InvalidTelnetAddress;

impl fmt::Display for InvalidTelnetAddress {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("expected host:port, for example 192.0.2.1:3083 or [2001:db8::1]:23")
    }
}

impl std::error::Error for InvalidTelnetAddress {}

impl TelnetAddress {
    /// Used when the address names none.
    pub const PORT: u16 = 23;
}

impl FromStr for TelnetAddress {
    type Err = InvalidTelnetAddress;

    fn from_str(text: &str) -> Result<Self, InvalidTelnetAddress> {
        let (host, port) = host_and_port(text, Self::PORT).ok_or(InvalidTelnetAddress)?;
        Ok(Self { host, port })
    }
}

impl fmt::Display for TelnetAddress {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write_place(f, &self.host, self.port, Self::PORT)
    }
}

pub(crate) fn host_and_port(place: &str, default_port: u16) -> Option<(String, u16)> {
    let (host, port) = if let Some(rest) = place.strip_prefix('[') {
        let (host, after) = rest.split_once(']')?;
        match after.strip_prefix(':') {
            Some(port) => (host, Some(port)),
            None if after.is_empty() => (host, None),
            None => return None,
        }
    } else {
        match place.split_once(':') {
            // More than one colon is an IPv6 address without a port.
            Some((host, port)) if !port.contains(':') => (host, Some(port)),
            _ => (place, None),
        }
    };
    let port = match port {
        Some(port) => port.parse().ok()?,
        None => default_port,
    };
    // Characters with a meaning in the known_hosts file can't be in a name.
    let allowed = |c: char| c.is_alphanumeric() || "-._:%".contains(c);
    let valid = !host.is_empty() && host.chars().all(allowed) && port != 0;
    valid.then(|| (host.into(), port))
}

pub(crate) fn write_place(
    f: &mut fmt::Formatter<'_>,
    host: &str,
    port: u16,
    default_port: u16,
) -> fmt::Result {
    if port == default_port {
        f.write_str(host)
    } else if host.contains(':') {
        write!(f, "[{host}]:{port}")
    } else {
        write!(f, "{host}:{port}")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_and_writes_addresses() {
        for (text, user, host, port, shown) in [
            ("device", None, "device", 22, "device"),
            ("a@device:22", Some("a"), "device", 22, "a@device"),
            (
                "a@b@device:2222",
                Some("a@b"),
                "device",
                2222,
                "a@b@device:2222",
            ),
            ("2001:db8::1", None, "2001:db8::1", 22, "2001:db8::1"),
            ("a@[::1]:830", Some("a"), "::1", 830, "a@[::1]:830"),
            ("[fe80::1%eth0]", None, "fe80::1%eth0", 22, "fe80::1%eth0"),
        ] {
            let address: SshAddress = text.parse().unwrap();
            assert_eq!(address.user.as_deref(), user, "{text}");
            assert_eq!((&*address.host, address.port), (host, port), "{text}");
            assert_eq!(address.to_string(), shown);
        }
    }

    #[test]
    fn refuses_what_is_not_an_address() {
        for text in [
            "",
            "@device",
            "a@",
            "device:",
            "device:0",
            "device:70000",
            "device:ssh",
            "[::1",
            "[::1]22",
            "a b",
            "*",
            "a,b",
            "#a",
            "a b@device",
            "@a@device\n",
        ] {
            assert_eq!(text.parse::<SshAddress>(), Err(InvalidAddress), "{text:?}");
        }
    }

    #[test]
    fn telnet_addresses_have_their_own_port() {
        for (text, host, port, shown) in [
            ("device", "device", 23, "device"),
            ("device:3083", "device", 3083, "device:3083"),
            ("[::1]:3083", "::1", 3083, "[::1]:3083"),
            ("::1", "::1", 23, "::1"),
        ] {
            let address: TelnetAddress = text.parse().unwrap();
            assert_eq!((&*address.host, address.port), (host, port), "{text}");
            assert_eq!(address.to_string(), shown);
        }
        for text in ["", "device:", "a@device", "device 23"] {
            let result = text.parse::<TelnetAddress>();
            assert_eq!(result, Err(InvalidTelnetAddress), "{text:?}");
        }
    }
}
