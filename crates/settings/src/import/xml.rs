//! XML exports in which a `key` element is a folder or a session, and the elements in a session are
//! its settings: `<string name="Hostname">192.0.2.1</string>`.

use std::collections::HashMap;

use roxmltree::{Document, Node};

use super::{Builder, Found, key_file, port};
use crate::session_settings::{Echo, Flow, ParityBit, Protocol, SessionSettings};

/// Settings that we don't have, and what they are when nobody set them.
const LEFT_OUT: [(&str, &str, &str); 12] = [
    ("Color Scheme", "", "Colors"),
    ("Credential Title", "", "Saved logins"),
    ("Emulation", "xterm", "Terminal types"),
    ("Firewall Name", "none", "Jump hosts and proxies"),
    ("Idle NO-OP Check", "0", "Protocol keep-alives"),
    ("Keymap Name", "default", "Key maps"),
    ("Log Filename", "", "Log file names"),
    ("Log Filename V2", "", "Log file names"),
    ("Port Forward Table V2", "", "Port forwards"),
    ("Use Login Script", "0", "Logon steps"),
    ("Use Script File", "0", "Logon steps"),
    ("Auto Reconnect", "0", "Auto reconnect"),
];

pub fn read(text: &str) -> Result<Found, String> {
    let document =
        Document::parse(text).map_err(|error| format!("This XML file is damaged: {error}."))?;
    let list = (document.descendants())
        .find(|node| is_key(node) && node.attribute("name") == Some("Sessions"))
        .ok_or("This XML file has no list of sessions that can be read.")?;
    let mut builder = Builder::default();
    // A list instead of a function that calls itself, so that no file is too deep.
    let mut waiting = vec![(list, vec![])];
    while let Some((folder, path)) = waiting.pop() {
        for key in folder.children().filter(is_key) {
            let name = key.attribute("name").unwrap_or_default();
            // It holds how the folder looks.
            if name == "__FolderData__" {
                continue;
            }
            let settings = settings(key);
            if is_session(&settings) {
                // At the top, this is what new sessions start with.
                let no_address = value(&settings, "Hostname").is_empty();
                if name == "Default" && path.is_empty() && no_address {
                    continue;
                }
                session(&mut builder, &path, name, &settings);
            } else {
                let mut path = path.clone();
                path.push(name);
                builder.folder(&path);
                waiting.push((key, path));
            }
        }
    }
    Ok(builder.found)
}

fn is_key(node: &Node) -> bool {
    node.has_tag_name("key")
}

fn settings<'a>(key: Node<'a, '_>) -> HashMap<&'a str, String> {
    let values = key
        .children()
        .filter(|node| node.is_element() && !is_key(node));
    values
        .filter_map(|node| {
            let lines = node.children().filter(Node::is_element);
            let lines: Vec<_> = lines.filter_map(|line| line.text()).collect();
            let text = match lines.is_empty() {
                true => node.text().unwrap_or_default().into(),
                false => lines.join("\n"),
            };
            Some((node.attribute("name")?, text))
        })
        .collect()
}

fn is_session(settings: &HashMap<&str, String>) -> bool {
    ["Is Session", "Protocol Name", "Hostname", "Com Port"]
        .iter()
        .any(|name| settings.contains_key(name))
}

fn value<'a>(settings: &'a HashMap<&str, String>, name: &str) -> &'a str {
    settings.get(name).map_or("", |value| value.trim())
}

fn session(builder: &mut Builder, path: &[&str], name: &str, from: &HashMap<&str, String>) {
    let get = |name| value(from, name);
    let number = |name| get(name).parse::<u32>().ok();
    let is_on = |name| number(name).is_some_and(|number| number != 0);
    let mut settings = SessionSettings::default();
    let address = match get("Protocol Name") {
        "" | "SSH2" => {
            settings.port = port(get("[SSH2] Port"));
            settings.user = Some(get("Username").into());
            let file = match get("Identity Filename V2") {
                "" => get("Identity Filename"),
                file => file,
            };
            // The name can say after :: what kind of file it is.
            let file = file.split("::").next().unwrap_or_default();
            if file.contains("${") {
                builder.leave_out("Key files in the other program's own folder");
            } else if !file.is_empty() && !is_on("Use Global Public Key") {
                key_file(file, &mut settings);
            }
            get("Hostname")
        }
        "Telnet" => {
            settings.protocol = Some(Protocol::Telnet);
            settings.port = port(get("Port"));
            settings.local_echo = is_on("Local Echo").then_some(Echo::On);
            get("Hostname")
        }
        "Serial" => {
            settings.protocol = Some(Protocol::Serial);
            settings.baud_rate = number("Baud Rate").filter(|baud| *baud >= 50 && *baud != 9600);
            settings.data_bits = number("Data Bits")
                .filter(|bits| (5..8).contains(bits))
                .map(|bits| bits as u8);
            settings.parity = match get("Parity") {
                "1" => Some(ParityBit::Odd),
                "2" => Some(ParityBit::Even),
                _ => None,
            };
            settings.stop_bits = (get("Stop Bits") == "2").then_some(2);
            settings.flow_control = if is_on("CTS Flow") {
                Some(Flow::Hardware)
            } else if is_on("XON Flow") {
                Some(Flow::Software)
            } else {
                None
            };
            get("Com Port")
        }
        other => {
            return builder.found.skip(name, format!("{other} isn't supported"));
        }
    };
    if is_on("Idle Check") && !get("Idle String").is_empty() {
        settings.idle_text = Some(typed_keys(get("Idle String")));
        settings.idle_minutes = (number("Idle Timeout"))
            .map(|seconds| seconds.div_ceil(60).clamp(1, 1440))
            .filter(|minutes| *minutes != 5);
    }
    for (setting, usual, what) in LEFT_OUT {
        let value = get(setting);
        if !value.is_empty() && !value.eq_ignore_ascii_case(usual) {
            builder.leave_out(what);
        }
    }
    let has_password = ["Password", "Password V2"]
        .iter()
        .any(|name| !get(name).is_empty());
    builder.found.passwords += usize::from(has_password);
    builder.add(path, name, address, get("Description"), settings);
}

/// Keys are written as `\r`, `\n`, `\t` and `\\`. Anything else stays as it is.
fn typed_keys(text: &str) -> String {
    let mut keys = String::new();
    let mut rest = text;
    while let Some(place) = rest.find('\\') {
        keys.push_str(&rest[..place]);
        rest = &rest[place..];
        let key = [("\\r", '\r'), ("\\n", '\n'), ("\\t", '\t'), ("\\\\", '\\')]
            .into_iter()
            .find(|(written, _)| rest.starts_with(written));
        let (key, length) = key.map_or(('\\', 1), |(_, key)| (key, 2));
        keys.push(key);
        rest = &rest[length..];
    }
    keys + rest
}
