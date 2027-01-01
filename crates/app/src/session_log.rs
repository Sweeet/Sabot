//! Where session logs go, and what they are called.

use std::fs::{self, File, OpenOptions};
use std::io::{self, ErrorKind};
use std::path::{Path, PathBuf};

use engine::LogFile;
use gpui::App;
use jiff::ZonedDateTime;
use settings::Log;

use crate::connection::typed_path;
use crate::file_names::{self, Labels};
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
pub fn create(folder: Option<PathBuf>, labels: &Labels, settings: &Log) -> io::Result<LogFile> {
    let folder = folder.ok_or_else(|| io::Error::other("there is no home folder"))?;
    let name = file_names::from_pattern(&settings.file_name, labels, &ZonedDateTime::now());
    let (path, file) = create_in(&folder, &name)
        .map_err(|error| io::Error::new(error.kind(), format!("{}: {error}", folder.display())))?;
    Ok(LogFile {
        path,
        file: Box::new(file),
        timestamps: settings.timestamps,
    })
}

/// `name` is a path in the folder, without an ending.
fn create_in(folder: &Path, name: &Path) -> io::Result<(PathBuf, File)> {
    let name = folder.join(name);
    fs::create_dir_all(name.parent().unwrap_or(folder))?;
    let mut options = OpenOptions::new();
    options.write(true).create_new(true);
    // Output can hold what other users of the computer shouldn't see.
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    let mut number = 1;
    loop {
        // An address can look as if it had an ending already.
        let mut path = name.clone().into_os_string();
        path.push(match number {
            1 => ".log".into(),
            number => format!(" ({number}).log"),
        });
        match options.open(&path) {
            // The name may have no time in it, or two tabs connect in the same second.
            Err(error) if error.kind() == ErrorKind::AlreadyExists && number < 10_000 => {
                number += 1;
            }
            file => return Ok((path.into(), file?)),
        }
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
        let labels = Labels {
            address: "192.0.2.1".into(),
            ..Labels::default()
        };
        let settings = Log {
            file_name: "new/{address}".into(),
            ..Log::default()
        };
        for name in ["192.0.2.1.log", "192.0.2.1 (2).log", "192.0.2.1 (3).log"] {
            let log = create(Some(folder.path().into()), &labels, &settings).unwrap();
            assert_eq!(log.path, folder.path().join("new").join(name));
        }
    }
}
