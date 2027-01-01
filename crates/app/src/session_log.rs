//! Where session logs go, and what they are called.

use std::fs::{self, OpenOptions};
use std::io::{self, ErrorKind};
use std::path::{Path, PathBuf};

use engine::LogFile;
use gpui::App;
use jiff::ZonedDateTime;

use crate::connection::typed_path;
use crate::preferences::{self, Preferences};

const FOLDER: &str = "Sabot logs";

/// `None` if the system doesn't say where the user's files go.
pub fn folder(cx: &App) -> Option<PathBuf> {
    let chosen = cx.global::<Preferences>().log().folder.trim();
    let chosen = match chosen.is_empty() {
        true => PathBuf::from(FOLDER),
        false => typed_path(chosen),
    };
    if chosen.is_absolute() {
        return Some(chosen);
    }
    Some(std::env::home_dir()?.join(chosen))
}

/// Creates a new file for a log that starts now.
pub fn create(folder: Option<PathBuf>, device: &str) -> io::Result<LogFile> {
    let folder = folder.ok_or_else(|| io::Error::other("there is no home folder"))?;
    let started = ZonedDateTime::now()
        .strftime("%Y-%m-%d %H-%M-%S")
        .to_string();
    create_in(&folder, &format!("{} {started}", file_name(device)))
        .map_err(|error| io::Error::new(error.kind(), format!("{}: {error}", folder.display())))
}

fn create_in(folder: &Path, name: &str) -> io::Result<LogFile> {
    fs::create_dir_all(folder)?;
    let mut options = OpenOptions::new();
    options.write(true).create_new(true);
    // Output can hold what other users of the computer shouldn't see.
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    let mut number = 1;
    loop {
        let path = folder.join(match number {
            1 => format!("{name}.log"),
            number => format!("{name} ({number}).log"),
        });
        match options.open(&path) {
            // Two tabs can connect to the same device in the same second.
            Err(error) if error.kind() == ErrorKind::AlreadyExists && number < 1000 => number += 1,
            file => {
                let file = Box::new(file?);
                return Ok(LogFile { path, file });
            }
        }
    }
}

/// Without the characters that a system doesn't allow in file names.
fn file_name(device: &str) -> String {
    let name: String = (device.chars().take(100))
        .map(|char| match char {
            '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|' => '-',
            char if char.is_control() => '-',
            char => char,
        })
        .collect();
    // A dot at the start hides a file.
    let name = name.trim().trim_start_matches(['.', '-']);
    match name {
        "" => "session".into(),
        name => name.into(),
    }
}

/// Shows the folder in the system's file manager, and creates it first if needed.
pub fn open_folder(cx: &App) {
    if let Some(folder) = folder(cx) {
        open(folder, cx);
    }
}

/// Shows any folder, and creates it first if needed.
pub fn open(folder: PathBuf, cx: &App) {
    cx.spawn(async move |cx| {
        let created = folder.clone();
        let creating = async move { fs::create_dir_all(created) };
        let result = cx.background_executor().spawn(creating).await;
        cx.update(|cx| match result {
            Ok(()) => cx.open_with_system(&folder),
            Err(error) => {
                let problem = format!("Could not create {}: {error}.", folder.display());
                preferences::show_problem(problem, cx);
            }
        });
    })
    .detach();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_log_gets_its_own_file() {
        let folder = tempfile::tempdir().unwrap();
        let folder = folder.path().join("new");
        for name in ["a.log", "a (2).log", "a (3).log"] {
            assert_eq!(create_in(&folder, "a").unwrap().path, folder.join(name));
        }
        for device in ["/dev/ttyUSB0", "2001:db8::1", "COM3", "..", "a\"<>|?*\n"] {
            let log = create(Some(folder.clone()), device).unwrap();
            assert_eq!(log.path.parent(), Some(&*folder));
        }
        assert_eq!(file_name("/dev/ttyUSB0"), "dev-ttyUSB0");
        assert_eq!(file_name("2001:db8::1"), "2001-db8--1");
        assert_eq!(file_name(".."), "session");
    }
}
