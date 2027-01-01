//! Lists with a `[Bookmarks]` section for each folder and a line for each session, such as
//! `name=#109#0%192.0.2.1%22%admin%...#...`. They are in `.mxtsessions` files.
//!
//! The format isn't documented. This reads the parts that several descriptions of it agree on.

use super::{Builder, Found, key_file, port};
use crate::session_settings::{Protocol, SessionSettings};

pub fn read(text: &str) -> Found {
    let mut builder = Builder::default();
    let mut in_list = false;
    let mut path: Vec<String> = vec![];
    for line in text.lines().map(str::trim) {
        if line.starts_with('[') {
            in_list = line.starts_with("[Bookmarks");
            path.clear();
            continue;
        }
        let Some((name, value)) = line.split_once('=').filter(|_| in_list) else {
            continue;
        };
        match name {
            "SubRep" => {
                path = value.split('\\').map(plain).collect();
                builder.folder(&path);
            }
            "ImgNum" => {}
            _ => session(&mut builder, &path, &plain(name), value),
        }
    }
    builder.found
}

/// Characters that the format uses itself are written as words.
fn plain(text: &str) -> String {
    [
        ("__PTVIRG__", ";"),
        ("__DBLQUO__", "\""),
        ("__PIPE__", "|"),
        ("__DIEZE__", "#"),
        ("__PERCENT__", "%"),
    ]
    .iter()
    .fold(text.to_owned(), |text, (word, char)| {
        text.replace(word, char)
    })
}

fn session(builder: &mut Builder, path: &[String], name: &str, value: &str) {
    // The number of the icon comes first.
    let parts = value.trim_start_matches('#').split('#').nth(1);
    let fields: Vec<_> = parts.unwrap_or_default().split('%').map(plain).collect();
    let field = |place: usize| fields.get(place).map_or("", |field| field.trim());
    let mut settings = SessionSettings {
        port: port(field(2)),
        ..SessionSettings::default()
    };
    match field(0) {
        "0" => {
            let user = field(3);
            if user.starts_with('[') {
                builder.leave_out("Saved logins");
            } else if !user.is_empty() && user != "<default>" {
                settings.user = Some(user.into());
            }
            let file = field(14);
            if file.starts_with("_ProfileDir_") || file.starts_with("_MyDocuments_") {
                builder.leave_out("Key files in the user's own folder");
            } else if !file.is_empty() && file != "0" && file != "-1" {
                key_file(&file.replacen("_CurrentDrive_", "C", 1), &mut settings);
            }
            if !field(7).is_empty() {
                builder.leave_out("Commands to run after login");
            }
            if !field(8).is_empty() {
                builder.leave_out("Jump hosts and proxies");
            }
        }
        "1" => settings.protocol = Some(Protocol::Telnet),
        kind => {
            let kind = match kind {
                "4" => "Remote Desktop",
                "5" => "VNC",
                "7" => "SFTP without a terminal",
                "8" => "A serial port in this kind of file",
                _ => "This kind of connection",
            };
            return builder.found.skip(name, format!("{kind} isn't supported"));
        }
    }
    builder.add(path, name, field(1), "", settings);
}
