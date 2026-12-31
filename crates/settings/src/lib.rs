//! Where settings are kept. Task 1.10 adds the settings files themselves.

use std::env;
use std::path::PathBuf;

const FOLDER: &str = "sabot";

/// The one folder for everything we keep, including known host keys. It may not exist yet.
/// `None` if the system doesn't say where the user's settings go.
pub fn folder() -> Option<PathBuf> {
    let base = if cfg!(windows) {
        absolute("APPDATA")
    } else if cfg!(target_os = "macos") {
        env::home_dir().map(|home| home.join("Library/Application Support"))
    } else {
        absolute("XDG_CONFIG_HOME").or_else(|| env::home_dir().map(|home| home.join(".config")))
    };
    base.map(|base| base.join(FOLDER))
}

fn absolute(variable: &str) -> Option<PathBuf> {
    let path = PathBuf::from(env::var_os(variable)?);
    path.is_absolute().then_some(path)
}
