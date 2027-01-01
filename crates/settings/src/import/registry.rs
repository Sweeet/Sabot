//! Saved sessions in an export of the Windows registry, as PuTTY keeps them.

use std::collections::HashMap;

use super::{Builder, Found, decode, key_file, port};
use crate::session_settings::{Echo, Flow, ParityBit, Protocol, SessionSettings};

pub fn read(text: &str) -> Found {
    let mut builder = Builder::default();
    let mut current: Option<(String, HashMap<&str, String>)> = None;
    for line in text.lines().map(str::trim) {
        if let Some(key) = line.strip_prefix('[') {
            if let Some((name, values)) = current.take() {
                session(&mut builder, &name, &values);
            }
            current = session_name(key).map(|name| (name, HashMap::new()));
        } else if let Some((_, values)) = &mut current
            && let Some((name, value)) = value(line)
        {
            values.insert(name, value);
        }
    }
    if let Some((name, values)) = current {
        session(&mut builder, &name, &values);
    }
    builder.found
}

/// `None` if the key isn't a session of the user's own.
fn session_name(key: &str) -> Option<String> {
    let key = key.strip_suffix(']')?;
    // A minus means that the key is to be deleted.
    let (_, name) = (key.split_once("\\Sessions\\")).filter(|_| !key.starts_with('-'))?;
    let name = unquote(name);
    (!name.contains('\\') && name != "Default Settings").then_some(name)
}

/// Turns `%20` and the like into characters.
fn unquote(name: &str) -> String {
    let mut bytes = vec![];
    let mut rest = name.as_bytes();
    while let [first, after @ ..] = rest {
        let code = (after.get(..2))
            .filter(|_| *first == b'%')
            .and_then(|code| u8::from_str_radix(std::str::from_utf8(code).ok()?, 16).ok());
        bytes.push(code.unwrap_or(*first));
        rest = if code.is_some() { &after[2..] } else { after };
    }
    decode(&bytes).into_owned()
}

/// Reads `"Name"="text"` and `"Name"=dword:00000016`. Numbers come back as people write them.
fn value(line: &str) -> Option<(&str, String)> {
    let (name, value) = line.strip_prefix('"')?.split_once("\"=")?;
    let value = match value.strip_prefix("dword:") {
        Some(number) => u32::from_str_radix(number, 16).ok()?.to_string(),
        None => {
            let text = value.strip_prefix('"')?.strip_suffix('"')?;
            let mut plain = String::new();
            let mut chars = text.chars();
            while let Some(char) = chars.next() {
                plain.push(if char == '\\' { chars.next()? } else { char });
            }
            plain
        }
    };
    Some((name, value))
}

fn session(builder: &mut Builder, name: &str, from: &HashMap<&str, String>) {
    let get = |name| from.get(name).map_or("", |value| value.trim());
    let mut settings = SessionSettings {
        port: port(get("PortNumber")),
        ..SessionSettings::default()
    };
    let address = match get("Protocol") {
        "" | "ssh" => {
            settings.user = Some(get("UserName"))
                .filter(|user| !user.is_empty())
                .map(Into::into);
            if !get("PublicKeyFile").is_empty() {
                key_file(get("PublicKeyFile"), &mut settings);
            }
            get("HostName")
        }
        "telnet" => {
            settings.protocol = Some(Protocol::Telnet);
            settings.local_echo = match get("LocalEcho") {
                "0" => Some(Echo::On),
                "1" => Some(Echo::Off),
                _ => None,
            };
            get("HostName")
        }
        "serial" => {
            settings.protocol = Some(Protocol::Serial);
            let number = |name| get(name).parse::<u32>().ok();
            settings.baud_rate = number("SerialSpeed").filter(|baud| *baud >= 50 && *baud != 9600);
            settings.data_bits = number("SerialDataBits")
                .filter(|bits| (5..8).contains(bits))
                .map(|bits| bits as u8);
            settings.parity = match get("SerialParity") {
                "1" => Some(ParityBit::Odd),
                "2" => Some(ParityBit::Even),
                _ => None,
            };
            // In halves.
            settings.stop_bits = (get("SerialStopHalfbits") == "4").then_some(2);
            settings.flow_control = match get("SerialFlowControl") {
                "1" => Some(Flow::Software),
                "2" => Some(Flow::Hardware),
                _ => None,
            };
            get("SerialLine")
        }
        other => {
            return builder.found.skip(name, format!("{other} isn't supported"));
        }
    };
    for (setting, usual, what) in [
        ("LogType", "0", "Session logs"),
        ("PortForwardings", "", "Port forwards"),
        ("ProxyMethod", "0", "Jump hosts and proxies"),
        ("RemoteCommand", "", "Commands to run after login"),
    ] {
        if !get(setting).is_empty() && get(setting) != usual {
            builder.leave_out(what);
        }
    }
    let has_password = !get("ProxyPassword").is_empty();
    builder.found.passwords += usize::from(has_password);
    builder.add::<&str>(&[], name, address, "", settings);
}
