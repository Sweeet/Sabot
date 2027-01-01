//! Paths and names on a device, and what a file from there may be called here.

use std::fmt;

/// A path on a device. It is bytes, because a device doesn't have to use UTF-8.
#[derive(Clone, Debug, Default, PartialEq, Eq, Hash)]
pub struct RemotePath(Vec<u8>);

impl RemotePath {
    pub fn as_bytes(&self) -> &[u8] {
        &self.0
    }

    pub fn join(&self, name: impl AsRef<[u8]>) -> Self {
        let mut path = self.0.clone();
        // Some network devices have drives, such as `flash:`.
        let is_drive = !path.starts_with(b"/") && path.ends_with(b":");
        if !(path.is_empty() || path.ends_with(b"/") || is_drive) {
            path.push(b'/');
        }
        path.extend_from_slice(name.as_ref());
        Self(path)
    }

    /// The folder this is in. `None` at the top.
    pub fn parent(&self) -> Option<Self> {
        let path = self.without_end_slash();
        let slash = path.iter().rposition(|&byte| byte == b'/')?;
        (path.len() > 1).then(|| Self(path[..slash.max(1)].to_vec()))
    }

    /// The last part.
    pub fn name(&self) -> &[u8] {
        let path = self.without_end_slash();
        let is_drive = !path.starts_with(b"/");
        let end = path
            .iter()
            .rposition(|&byte| byte == b'/' || is_drive && byte == b':');
        end.map_or(path, |end| &path[end + 1..])
    }

    fn without_end_slash(&self) -> &[u8] {
        let end = self.0.iter().rposition(|&byte| byte != b'/');
        end.map_or(&self.0[..self.0.len().min(1)], |end| &self.0[..=end])
    }
}

impl From<&str> for RemotePath {
    fn from(path: &str) -> Self {
        Self(path.into())
    }
}

impl From<Vec<u8>> for RemotePath {
    fn from(path: Vec<u8>) -> Self {
        Self(path)
    }
}

impl fmt::Display for RemotePath {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&shown(&self.0))
    }
}

/// A name or path as text to read.
pub fn shown(name: &[u8]) -> String {
    (String::from_utf8_lossy(name).chars())
        .map(|char| if char.is_control() { '\u{fffd}' } else { char })
        .collect()
}

/// Whether a name in a folder listing can be one. Anything else could point outside the folder.
pub(super) fn is_name(name: &[u8]) -> bool {
    !matches!(name, b"" | b"." | b"..") && !name.iter().any(|byte| matches!(byte, b'/' | 0))
}

/// What to call a file from a device here. The device chooses the name, so it must not be able to
/// point to another folder or a device of Windows.
pub(super) fn local_name(name: &[u8], windows: bool) -> String {
    let name = String::from_utf8_lossy(name);
    let mut name: String = (name.chars())
        .map(|char| match char {
            '/' => '_',
            '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|' if windows => '_',
            char if char.is_control() => '_',
            char => char,
        })
        .collect();
    if windows {
        // Windows drops these, and then it would be another name.
        if name.ends_with(['.', ' ']) {
            name.pop();
            name.push('_');
        }
        let stem = name.split('.').next().unwrap_or_default().trim_end();
        let stem = stem.to_uppercase();
        let numbered = (stem.strip_prefix("COM"))
            .or_else(|| stem.strip_prefix("LPT"))
            .is_some_and(|number| {
                matches!(number, "¹" | "²" | "³")
                    || number.len() == 1 && number.as_bytes()[0].is_ascii_digit()
            });
        let reserved = ["CON", "PRN", "AUX", "NUL", "CONIN$", "CONOUT$"];
        if numbered || reserved.contains(&&*stem) {
            name.insert(0, '_');
        }
    }
    match &*name {
        "" | "." | ".." => "_".into(),
        _ => name,
    }
}

/// For a POSIX shell. Plain paths stay as they are, because network devices know no quotes.
pub(super) fn quoted(path: &RemotePath) -> Vec<u8> {
    let mut path = path.0.clone();
    if path.starts_with(b"-") {
        // It would be read as an option.
        path.splice(..0, *b"./");
    }
    let plain = |byte: &u8| byte.is_ascii_alphanumeric() || b"/._-:@%+=,".contains(byte);
    if !path.is_empty() && path.iter().all(plain) {
        return path;
    }
    let mut quoted = vec![b'\''];
    for byte in path {
        match byte {
            b'\'' => quoted.extend_from_slice(b"'\\''"),
            byte => quoted.push(byte),
        }
    }
    quoted.push(b'\'');
    quoted
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn paths_go_up_and_down() {
        for (path, parent, name) in [
            ("/", None, ""),
            ("/etc", Some("/"), "etc"),
            ("/etc/ssh/", Some("/etc"), "ssh"),
            ("//", None, ""),
            ("flash:image.bin", None, "image.bin"),
            ("file", None, "file"),
            ("", None, ""),
        ] {
            let path = RemotePath::from(path);
            assert_eq!(path.parent(), parent.map(Into::into), "{path}");
            let name = name.as_bytes();
            assert!(path.name() == name || name.is_empty(), "{path}");
        }
        for (folder, joined) in [
            ("/", "/a"),
            ("/etc", "/etc/a"),
            ("/c:", "/c:/a"),
            ("flash:", "flash:a"),
            ("", "a"),
        ] {
            assert_eq!(RemotePath::from(folder).join("a"), joined.into());
        }
    }

    #[test]
    fn names_from_a_device_stay_in_their_folder() {
        for name in ["", ".", "..", "../a", "a/b", "/etc/passwd", "a\0"] {
            assert!(!is_name(name.as_bytes()), "{name:?}");
        }
        for (name, unix, windows) in [
            ("run.cfg", "run.cfg", "run.cfg"),
            ("..", "_", "._"),
            ("a/b", "a_b", "a_b"),
            ("..\\..\\a", "..\\..\\a", ".._.._a"),
            ("C:\\a", "C:\\a", "C__a"),
            ("a:hidden", "a:hidden", "a_hidden"),
            ("nul.txt", "nul.txt", "_nul.txt"),
            ("com1", "com1", "_com1"),
            ("comet", "comet", "comet"),
            ("end. ", "end. ", "end._"),
            ("a\nb", "a_b", "a_b"),
        ] {
            assert_eq!(local_name(name.as_bytes(), false), unix);
            assert_eq!(local_name(name.as_bytes(), true), windows);
        }
    }

    #[test]
    fn a_shell_reads_a_path_as_one_word() {
        for (path, expected) in [
            ("flash:/image-17.9.bin", "flash:/image-17.9.bin"),
            ("-rf", "./-rf"),
            ("", "''"),
            ("a b", "'a b'"),
            ("$(reboot)", "'$(reboot)'"),
            ("it's; x", "'it'\\''s; x'"),
            ("a\nb", "'a\nb'"),
        ] {
            let quoted = String::from_utf8(quoted(&path.into())).unwrap();
            assert_eq!(quoted, expected);
        }
    }
}
