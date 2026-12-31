//! Finds the shells on this computer.

use crate::local_shell::spawn;
use crate::{CloseReason, Event, Link, LocalShell, Transport};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct InstalledShell {
    /// What people pick it by, such as "PowerShell" or "zsh". No two are the same.
    pub name: String,
    pub shell: LocalShell,
}

/// The shells on this computer, with the usual one first.
///
/// This reads files and the Windows registry, so don't call it on the UI thread. It starts no
/// program, so WSL stays asleep until one of its shells is opened.
pub fn installed_shells() -> Vec<InstalledShell> {
    platform::find()
}

/// The installed shell with this name, in capitals or not. If there is none, the session fails
/// with a message that lists the names it could have been.
#[derive(Clone, Debug)]
pub struct ShellNamed(pub String);

impl Transport for ShellNamed {
    fn start(self: Box<Self>, link: Link) {
        let events = link.events.clone();
        if let Err(error) = spawn("shell-find", move || find_and_start(&self.0, link)) {
            // The queue is still empty, so there is room.
            let _ = events.try_send(Event::Closed(CloseReason::Failed(error.to_string())));
        }
    }
}

fn find_and_start(name: &str, link: Link) {
    let mut shells = installed_shells();
    let wanted = name.to_lowercase();
    match shells.iter().position(|s| s.name.to_lowercase() == wanted) {
        Some(index) => Box::new(shells.swap_remove(index).shell).start(link),
        None => {
            let names: Vec<_> = shells.into_iter().map(|shell| shell.name).collect();
            let reason = format!(
                "No shell is named \"{name}\". This computer has: {}",
                names.join(", ")
            );
            let _ = link
                .events
                .blocking_send(Event::Closed(CloseReason::Failed(reason)));
        }
    }
}

#[cfg(unix)]
mod platform {
    use std::fs;
    use std::path::{Path, PathBuf};

    use portable_pty::CommandBuilder;

    use super::InstalledShell;
    use crate::LocalShell;

    /// Listed in `/etc/shells` on some systems, but not something to type commands in.
    const NOT_SHELLS: [&str; 7] = [
        "false",
        "git-shell",
        "nologin",
        "rbash",
        "screen",
        "tmux",
        "true",
    ];

    pub fn find() -> Vec<InstalledShell> {
        let own = CommandBuilder::new_default_prog().get_shell();
        let listed = fs::read_to_string("/etc/shells").unwrap_or_default();
        named(&own, &listed)
    }

    fn named(own: &str, listed: &str) -> Vec<InstalledShell> {
        let mut seen: Vec<(&str, PathBuf)> = vec![];
        let mut shells: Vec<InstalledShell> = vec![];
        let listed = listed.lines().map(str::trim);
        for path in std::iter::once(own).chain(listed) {
            let Some(name) = Path::new(path).file_name().and_then(|name| name.to_str()) else {
                continue;
            };
            if !path.starts_with('/') || NOT_SHELLS.contains(&name) {
                continue;
            }
            // The same shell is often listed as both /bin/bash and /usr/bin/bash. The name counts
            // too, because busybox is many shells in one file.
            let Ok(file) = fs::canonicalize(path) else {
                continue;
            };
            let found = (name, file);
            if seen.contains(&found) {
                continue;
            }
            seen.push(found);
            let taken = shells.iter().any(|shell| shell.name == name);
            shells.push(InstalledShell {
                // Homebrew's bash beside the one that came with macOS, for example.
                name: if taken {
                    format!("{name} ({path})")
                } else {
                    name.into()
                },
                shell: LocalShell {
                    program: Some(path.into()),
                    args: vec![],
                    login: true,
                },
            });
        }
        shells
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        fn names(own: &str, listed: &str) -> Vec<String> {
            let shells = named(own, listed);
            shells.into_iter().map(|shell| shell.name).collect()
        }

        #[test]
        fn lists_the_own_shell_first_and_each_shell_once() {
            let listed = "# comment\n\n/bin/sh\n/bin/bash\n/bin/bash\n/no/such/zsh\n";
            assert_eq!(names("/bin/bash", listed), ["bash", "sh"]);
        }

        #[test]
        fn works_without_a_list() {
            assert_eq!(names("/bin/sh", ""), ["sh"]);
        }

        #[test]
        fn tells_two_shells_with_one_name_apart() {
            let folder = std::env::temp_dir().join(format!("shells-{}", std::process::id()));
            fs::create_dir_all(&folder).unwrap();
            let other = folder.join("bash");
            fs::write(&other, "").unwrap();
            let other = other.to_str().unwrap().to_owned();
            let found = names("/bin/bash", &other);
            fs::remove_dir_all(&folder).unwrap();
            assert_eq!(found, ["bash".to_owned(), format!("bash ({other})")]);
        }
    }
}

#[cfg(windows)]
mod platform {
    use std::env;
    use std::path::{Path, PathBuf};

    use windows_registry::CURRENT_USER;

    use super::InstalledShell;
    use crate::LocalShell;

    const WSL: &str = r"Software\Microsoft\Windows\CurrentVersion\Lxss";
    /// The `State` of a distribution that is neither being installed nor removed.
    const WSL_INSTALLED: u32 = 1;

    pub fn find() -> Vec<InstalledShell> {
        let system = env::var_os("SystemRoot").map_or_else(|| r"C:\Windows".into(), PathBuf::from);
        let system = system.join("System32");
        let command_prompt =
            env::var_os("ComSpec").map_or_else(|| system.join("cmd.exe"), PathBuf::from);
        let windows_powershell = system.join(r"WindowsPowerShell\v1.0\powershell.exe");

        let mut shells = vec![];
        let mut add = |name: &str, program: &Path, args: &[&str]| {
            if exists(program) {
                shells.push(InstalledShell {
                    name: name.into(),
                    shell: LocalShell {
                        program: Some(program.to_string_lossy().into_owned()),
                        args: args.iter().map(|&arg| arg.into()).collect(),
                        login: false,
                    },
                });
            }
        };
        add("Command Prompt", &command_prompt, &[]);
        add("Windows PowerShell", &windows_powershell, &[]);
        // Version 6 and later, which is installed separately.
        if let Some(powershell) = find_powershell() {
            add("PowerShell", &powershell, &[]);
        }
        let wsl = system.join("wsl.exe");
        for name in wsl_distributions() {
            // "~" starts in the Linux home folder instead of the Windows one.
            add(&format!("{name} (WSL)"), &wsl, &["~", "-d", &name]);
        }
        shells
    }

    /// The Store installs programs as links that can be started but not followed, so
    /// `Path::exists` says they are missing.
    fn exists(program: &Path) -> bool {
        program.symlink_metadata().is_ok()
    }

    fn find_powershell() -> Option<PathBuf> {
        let installed = env::var_os("ProgramFiles")
            .map(|folder| PathBuf::from(folder).join(r"PowerShell\7\pwsh.exe"));
        let path = env::var_os("PATH").unwrap_or_default();
        let on_path = env::split_paths(&path).map(|folder| folder.join("pwsh.exe"));
        installed
            .into_iter()
            .chain(on_path)
            .find(|program| program.is_absolute() && exists(program))
    }

    /// The default distribution comes first. `wsl.exe --list` would tell too, but it starts the
    /// WSL service, and its output differs between versions and languages.
    fn wsl_distributions() -> Vec<String> {
        let Ok(wsl) = CURRENT_USER.open(WSL) else {
            return vec![];
        };
        let default = wsl.get_string("DefaultDistribution").unwrap_or_default();
        let Ok(ids) = wsl.keys() else {
            return vec![];
        };
        let mut found: Vec<(bool, String)> = ids
            .filter_map(|id| {
                let distribution = wsl.open(&id).ok()?;
                let name = distribution.get_string("DistributionName").ok()?;
                let state = distribution.get_u32("State").ok()?;
                // Docker and Rancher Desktop keep their own machinery in these.
                let internal =
                    name.starts_with("docker-desktop") || name.starts_with("rancher-desktop");
                (state == WSL_INSTALLED && !internal).then_some((id != default, name))
            })
            .collect();
        found.sort();
        found.into_iter().map(|(_, name)| name).collect()
    }
}
