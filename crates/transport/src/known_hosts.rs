//! The saved keys of known devices, in OpenSSH's `known_hosts` format.
//!
//! We keep our own file and also read OpenSSH's, which we never change. We decide ourselves what
//! a key means, because russh treats an unreadable file as an empty one and a different type of
//! key as an unknown device.
//!
//! Everything here reads or writes files, so it never runs on the UI thread.

use std::fmt;
use std::fs::{self, OpenOptions};
use std::io::{self, ErrorKind, Write};
use std::path::{Path, PathBuf};

use hmac::{Hmac, KeyInit, Mac};
use russh::keys::ssh_key::known_hosts::{Entry, HostPatterns, Marker};
use russh::keys::{Algorithm, EcdsaCurve, HashAlg, PublicKey};
use sha1::Sha1;

use crate::SshAddress;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct KnownHosts {
    /// Our own file. It doesn't have to exist yet.
    pub ours: PathBuf,
    /// The user's OpenSSH file, which is only read.
    pub openssh: Option<PathBuf>,
}

/// A device's key, the way a person compares it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct KeyInfo {
    /// For example "Ed25519" or "RSA, 2048 bits".
    pub kind: String,
    /// SHA-256 in OpenSSH's form: `SHA256:` and Base64.
    pub fingerprint: String,
}

impl KeyInfo {
    pub(crate) fn new(key: &PublicKey) -> Self {
        let kind = match (key.algorithm(), key.key_data().rsa()) {
            (_, Some(rsa)) => format!("RSA, {} bits", rsa.key_size()),
            (Algorithm::Ed25519, _) => "Ed25519".into(),
            (Algorithm::Ecdsa { curve }, _) => match curve {
                EcdsaCurve::NistP256 => "ECDSA P-256".into(),
                EcdsaCurve::NistP384 => "ECDSA P-384".into(),
                EcdsaCurve::NistP521 => "ECDSA P-521".into(),
            },
            (Algorithm::Dsa, _) => "DSA".into(),
            (other, _) => other.to_string(),
        };
        Self {
            kind,
            fingerprint: key.fingerprint(HashAlg::Sha256).to_string(),
        }
    }
}

impl fmt::Display for KeyInfo {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{} ({})", self.fingerprint, self.kind)
    }
}

/// A device showed another key than the one saved for it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HostKeyChange {
    pub address: SshAddress,
    pub new: KeyInfo,
    pub saved: Vec<KeyInfo>,
    /// Where the first of the saved keys is.
    pub file: PathBuf,
    pub line: usize,
    /// The key is in our own file, so [`KnownHosts::forget`] can remove it.
    pub can_forget: bool,
}

/// What the files say about one device.
#[derive(Clone, Debug, Default)]
pub(crate) struct SavedKeys {
    keys: Vec<SavedKey>,
    revoked: Vec<SavedKey>,
    ours: bool,
}

#[derive(Clone, Debug)]
struct SavedKey {
    key: PublicKey,
    file: PathBuf,
    line: usize,
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Verdict {
    Known,
    Unknown,
    Changed(Box<HostKeyChange>),
    /// The file and line that revoke the key.
    Revoked(PathBuf, usize),
}

impl SavedKeys {
    pub(crate) fn check(&self, address: &SshAddress, key: &PublicKey) -> Verdict {
        let same = |saved: &&SavedKey| saved.key.key_data() == key.key_data();
        if let Some(revoked) = self.revoked.iter().find(same) {
            return Verdict::Revoked(revoked.file.clone(), revoked.line);
        }
        let Some(first) = self.keys.first() else {
            return Verdict::Unknown;
        };
        if self.keys.iter().any(|saved| same(&saved)) {
            return Verdict::Known;
        }
        Verdict::Changed(Box::new(HostKeyChange {
            address: address.clone(),
            new: KeyInfo::new(key),
            saved: self.keys.iter().map(|k| KeyInfo::new(&k.key)).collect(),
            file: first.file.clone(),
            line: first.line,
            can_forget: self.ours,
        }))
    }

    /// The types of key saved for the device. Asking for these first keeps a device that has
    /// several keys from looking changed.
    pub(crate) fn algorithms(&self) -> impl Iterator<Item = Algorithm> {
        self.keys.iter().map(|saved| saved.key.algorithm())
    }
}

impl KnownHosts {
    /// Looks a device up. If both files know it, ours wins.
    pub(crate) fn load(&self, address: &SshAddress) -> Result<SavedKeys, String> {
        let name = file_name(address);
        let mut ours = SavedKeys::default();
        read_keys(&self.ours, &name, &mut ours)?;
        let mut openssh = SavedKeys::default();
        if let Some(path) = &self.openssh {
            read_keys(path, &name, &mut openssh)?;
        }
        let mut revoked = ours.revoked;
        revoked.append(&mut openssh.revoked);
        let known_to_us = !ours.keys.is_empty();
        Ok(SavedKeys {
            keys: if known_to_us { ours.keys } else { openssh.keys },
            revoked,
            ours: known_to_us,
        })
    }

    /// Adds a key to our file.
    pub(crate) fn save(&self, address: &SshAddress, key: &PublicKey) -> io::Result<()> {
        if let Some(folder) = self.ours.parent() {
            fs::create_dir_all(folder)?;
        }
        let mut key = key.clone();
        key.set_comment("");
        let key = key.to_openssh().map_err(io::Error::other)?;
        let mut line = format!("{} {}\n", file_name(address), key.trim_end());
        // Someone may have edited the file and left out the end of the last line.
        if read(&self.ours)?.is_some_and(|text| !text.is_empty() && !text.ends_with(b"\n")) {
            line.insert(0, '\n');
        }
        // One write at the end of the file, so that another copy of the app can add one too.
        let mut file = OpenOptions::new()
            .append(true)
            .create(true)
            .open(&self.ours)?;
        file.write_all(line.as_bytes())?;
        file.sync_all()
    }

    /// Removes a device from our file, so that the next connection asks as for a new one.
    pub fn forget(&self, address: &SshAddress) -> io::Result<()> {
        let name = file_name(address);
        let Some(bytes) = read(&self.ours)? else {
            return Ok(());
        };
        let text = String::from_utf8(bytes)
            .map_err(|_| io::Error::new(ErrorKind::InvalidData, "the file isn't plain text"))?;

        let mut kept = String::with_capacity(text.len());
        for (index, line) in text.split_inclusive('\n').enumerate() {
            let Some((fields, patterns)) = split_line(line) else {
                kept.push_str(line);
                continue;
            };
            // A revoked key stays revoked.
            if fields.marker.is_some() || !patterns.is_some_and(|p| matches(&p, &name)) {
                kept.push_str(line);
                continue;
            }
            // A line can name several devices. The others keep their key.
            let others: Vec<_> = fields
                .hosts
                .split(',')
                .filter(|host| !host.is_empty() && !host.eq_ignore_ascii_case(&name))
                .collect();
            if others.is_empty() || fields.hosts.starts_with('|') {
                continue;
            }
            let others = others.join(",");
            if others
                .parse()
                .is_ok_and(|patterns| matches(&patterns, &name))
            {
                return Err(io::Error::other(format!(
                    "line {} covers several devices, so it has to be edited by hand",
                    index + 1
                )));
            }
            kept.push_str(&line.replacen(fields.hosts, &others, 1));
        }

        // Written beside the file and then swapped in, so a crash can't leave half of it.
        let mut new = self.ours.clone().into_os_string();
        new.push(format!(".{}.new", std::process::id()));
        let written = (|| {
            let mut file = fs::File::create(&new)?;
            file.write_all(kept.as_bytes())?;
            file.sync_all()?;
            drop(file);
            fs::rename(&new, &self.ours)
        })();
        if written.is_err() {
            let _ = fs::remove_file(&new);
        }
        written
    }
}

/// The name a device has in the file.
fn file_name(address: &SshAddress) -> String {
    let host = address.host.to_lowercase();
    match address.port {
        22 => host,
        port => format!("[{host}]:{port}"),
    }
}

/// `None` if there is no file.
fn read(path: &Path) -> io::Result<Option<Vec<u8>>> {
    match fs::read(path) {
        Ok(bytes) => Ok(Some(bytes)),
        Err(error) if error.kind() == ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error),
    }
}

/// Collects the keys saved for `name`. A line about another device can hold anything, but one
/// about this device has to be readable, or a changed key could look like a new device.
fn read_keys(path: &Path, name: &str, found: &mut SavedKeys) -> Result<(), String> {
    let unreadable = |why: &dyn fmt::Display| {
        format!(
            "The file with known device keys can't be read, so the device's key can't be \
             checked. {}: {why}",
            path.display()
        )
    };
    let Some(bytes) = read(path).map_err(|error| unreadable(&error))? else {
        return Ok(());
    };
    // A file in another encoding, such as UTF-16, would otherwise look like one with no devices.
    let text = std::str::from_utf8(&bytes)
        .ok()
        .filter(|text| !text.contains('\0'))
        .ok_or_else(|| unreadable(&"it isn't plain text"))?;

    for (index, line) in text.trim_start_matches('\u{feff}').lines().enumerate() {
        let Some((_, patterns)) = split_line(line) else {
            continue;
        };
        let damaged = || unreadable(&format_args!("line {} is damaged", index + 1));
        if !matches(&patterns.ok_or_else(damaged)?, name) {
            continue;
        }
        let entry: Entry = line.trim().parse().map_err(|_| damaged())?;
        let saved = SavedKey {
            key: entry.public_key().clone(),
            file: path.to_owned(),
            line: index + 1,
        };
        match entry.marker() {
            None => found.keys.push(saved),
            Some(Marker::Revoked) => found.revoked.push(saved),
            // We never ask for certificates, so these can't apply.
            Some(Marker::CertAuthority) => {}
        }
    }
    Ok(())
}

struct Fields<'a> {
    marker: Option<&'a str>,
    hosts: &'a str,
}

/// The start of a line, and its host names if those can be read. `None` for an empty line or a
/// comment.
fn split_line(line: &str) -> Option<(Fields<'_>, Option<HostPatterns>)> {
    let mut fields = line.split_whitespace();
    let first = fields.next().filter(|first| !first.starts_with('#'))?;
    let (marker, hosts) = match first.strip_prefix('@') {
        Some(_) => (Some(first), fields.next().unwrap_or_default()),
        None => (None, first),
    };
    Some((Fields { marker, hosts }, hosts.parse().ok()))
}

fn matches(patterns: &HostPatterns, name: &str) -> bool {
    match patterns {
        HostPatterns::HashedName { salt, hash } => Hmac::<Sha1>::new_from_slice(salt)
            .is_ok_and(|mac| mac.chain_update(name).verify_slice(hash).is_ok()),
        HostPatterns::Patterns(patterns) => {
            let mut matched = false;
            for pattern in patterns {
                let pattern = pattern.to_lowercase();
                match pattern.strip_prefix('!') {
                    Some(pattern) if wildcard(pattern.as_bytes(), name.as_bytes()) => return false,
                    Some(_) => {}
                    None => matched |= wildcard(pattern.as_bytes(), name.as_bytes()),
                }
            }
            matched
        }
    }
}

/// Matches `*` and `?`.
fn wildcard(pattern: &[u8], text: &[u8]) -> bool {
    let (mut p, mut t) = (0, 0);
    // Where to go on from if the last `*` has to cover one more character.
    let mut star = None;
    while t < text.len() {
        match pattern.get(p) {
            Some(b'*') => {
                star = Some((p + 1, t + 1));
                p += 1;
            }
            Some(&c) if c == b'?' || c == text[t] => {
                p += 1;
                t += 1;
            }
            _ => {
                let Some((after, next)) = star else {
                    return false;
                };
                star = Some((after, next + 1));
                (p, t) = (after, next);
            }
        }
    }
    pattern[p..].iter().all(|&c| c == b'*')
}

#[cfg(test)]
mod tests {
    use super::*;

    const ED25519: &str =
        "ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIJdD7y3aLq454yWBdwLWbieU1ebz9/cu7/QEXn9OIeZJ";
    const OTHER: &str =
        "ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIA6rWI3G1sz07DnfFlrouTcysQlj2P+jpNSOEWD9OJ3X";
    /// `example.com`, hashed.
    const HASHED: &str = "|1|O33ESRMWPVkMYIwJ1Uw+n877jTo=|nuuC5vEqXlEZ/8BXQR7m619W6Ak=";

    struct Files {
        folder: tempfile::TempDir,
        hosts: KnownHosts,
    }

    fn files(ours: &str, openssh: &str) -> Files {
        let folder = tempfile::tempdir().unwrap();
        let hosts = KnownHosts {
            ours: folder.path().join("ours"),
            openssh: Some(folder.path().join("openssh")),
        };
        fs::write(&hosts.ours, ours).unwrap();
        fs::write(hosts.openssh.as_ref().unwrap(), openssh).unwrap();
        Files { folder, hosts }
    }

    fn key(text: &str) -> PublicKey {
        PublicKey::from_openssh(text).unwrap()
    }

    fn address(text: &str) -> SshAddress {
        text.parse().unwrap()
    }

    fn check(hosts: &KnownHosts, device: &str, shown: &str) -> Verdict {
        let device = address(device);
        hosts.load(&device).unwrap().check(&device, &key(shown))
    }

    fn changed(verdict: Verdict) -> HostKeyChange {
        match verdict {
            Verdict::Changed(change) => *change,
            other => panic!("expected a changed key, got {other:?}"),
        }
    }

    #[test]
    fn saved_key_is_known_under_its_port_only() {
        let files = files("", "");
        let device = address("Device.Example:2222");
        files.hosts.save(&device, &key(ED25519)).unwrap();
        assert_eq!(
            check(&files.hosts, "device.example:2222", ED25519),
            Verdict::Known
        );
        assert_eq!(
            check(&files.hosts, "device.example", ED25519),
            Verdict::Unknown
        );
        let text = fs::read_to_string(&files.hosts.ours).unwrap();
        assert_eq!(text, format!("[device.example]:2222 {ED25519}\n"));
    }

    #[test]
    fn missing_files_and_folders_are_empty() {
        let folder = tempfile::tempdir().unwrap();
        let hosts = KnownHosts {
            ours: folder.path().join("new/known_hosts"),
            openssh: Some(folder.path().join("none")),
        };
        assert_eq!(check(&hosts, "a", ED25519), Verdict::Unknown);
        hosts.forget(&address("a")).unwrap();
        hosts.save(&address("a"), &key(ED25519)).unwrap();
        assert_eq!(check(&hosts, "a", ED25519), Verdict::Known);
    }

    #[test]
    fn saving_after_an_unfinished_line_keeps_both() {
        let files = files(&format!("a {ED25519}"), "");
        files.hosts.save(&address("b"), &key(OTHER)).unwrap();
        assert_eq!(check(&files.hosts, "a", ED25519), Verdict::Known);
        assert_eq!(check(&files.hosts, "b", OTHER), Verdict::Known);
    }

    #[test]
    fn our_file_wins() {
        let files = files(
            &format!("a {ED25519}\n"),
            &format!("a {OTHER}\nb {OTHER}\n"),
        );
        assert_eq!(check(&files.hosts, "a", ED25519), Verdict::Known);
        assert!(changed(check(&files.hosts, "a", OTHER)).can_forget);
        assert_eq!(check(&files.hosts, "b", OTHER), Verdict::Known);
        let change = changed(check(&files.hosts, "b", ED25519));
        assert!(!change.can_forget);
        assert_eq!(change.line, 2);
        assert_eq!(change.saved, [KeyInfo::new(&key(OTHER))]);
    }

    #[test]
    fn another_type_of_key_is_a_changed_key() {
        let ecdsa = "ecdsa-sha2-nistp256 AAAAE2VjZHNhLXNoYTItbmlzdHAyNTYAAAAIbmlzdHAyNTYAAABBBHwf2HMM5TRXvo2SQJjsNkiDD5KqiiNjrGVv3UUh+mMT5RHxiRtOnlqvjhQtBq0VpmpCV/PwUdhOig4vkbqAcEc=";
        let files = files(&format!("a {ecdsa}\n"), "");
        let change = changed(check(&files.hosts, "a", ED25519));
        assert_eq!(change.saved[0].kind, "ECDSA P-256");
        assert_eq!(change.new.kind, "Ed25519");
    }

    #[test]
    fn patterns_hashes_and_comments() {
        let files = files(
            "",
            &format!(
                "# a {OTHER}\n\n*.lab,!old.lab {ED25519}\n{HASHED} {ED25519} note\n10.0.0.? {ED25519}\n"
            ),
        );
        for known in ["one.lab", "example.com", "10.0.0.7"] {
            assert_eq!(
                check(&files.hosts, known, ED25519),
                Verdict::Known,
                "{known}"
            );
        }
        for unknown in ["old.lab", "lab", "a", "10.0.0.77", "example.org"] {
            assert_eq!(
                check(&files.hosts, unknown, ED25519),
                Verdict::Unknown,
                "{unknown}"
            );
        }
    }

    #[test]
    fn revoked_key_is_refused_from_either_file() {
        let files = files(
            &format!("a {ED25519}\n"),
            &format!("@revoked * {ED25519}\n"),
        );
        assert!(matches!(
            check(&files.hosts, "a", ED25519),
            Verdict::Revoked(_, 1)
        ));
    }

    #[test]
    fn unreadable_file_is_an_error() {
        let device = address("a");
        let utf16: Vec<u8> = format!("a {ED25519}\n")
            .encode_utf16()
            .flat_map(u16::to_le_bytes)
            .collect();
        for damage in [
            b"a ssh-ed25519 AAAAC3Nza\n".to_vec(),
            b"a\n".to_vec(),
            vec![0xff, 0xfe, 0xfd],
            utf16,
        ] {
            let files = files("", "");
            fs::write(&files.hosts.ours, &damage).unwrap();
            let error = files.hosts.load(&device).unwrap_err();
            assert!(error.contains("can't be read"), "{error}");
        }
        // Something is there, but it isn't a file.
        let mut files = files("", "");
        files.hosts.ours = files.folder.path().to_owned();
        assert!(files.hosts.load(&device).is_err());
    }

    #[test]
    fn damage_on_another_device_is_ignored() {
        let files = files(&format!("b ssh-ed25519 broken\na {ED25519}\n"), "");
        assert_eq!(check(&files.hosts, "a", ED25519), Verdict::Known);
    }

    #[test]
    fn forgetting_keeps_everything_else() {
        let files = files(
            &format!("# mine\na {ED25519}\nb,a,c {OTHER}\n{HASHED} {OTHER}\n@revoked a {OTHER}\n"),
            "",
        );
        files.hosts.forget(&address("a")).unwrap();
        files.hosts.forget(&address("example.com")).unwrap();
        let text = fs::read_to_string(&files.hosts.ours).unwrap();
        assert_eq!(text, format!("# mine\nb,c {OTHER}\n@revoked a {OTHER}\n"));
        assert_eq!(check(&files.hosts, "a", ED25519), Verdict::Unknown);
        // No leftovers from the swap.
        assert_eq!(fs::read_dir(files.folder.path()).unwrap().count(), 2);
    }

    #[test]
    fn a_pattern_for_many_devices_is_not_forgotten() {
        let before = format!("*.lab {ED25519}\n");
        let files = files(&before, "");
        assert!(files.hosts.forget(&address("one.lab")).is_err());
        assert_eq!(fs::read_to_string(&files.hosts.ours).unwrap(), before);
    }
}
