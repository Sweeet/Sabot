//! Reading a text file that is going to be typed into a session.

use std::fs::File;
use std::io::{self, Read as _};
use std::path::Path;

use encoding_rs::{Encoding, UTF_8, WINDOWS_1252};

/// The preview holds all of it.
const MAX_SIZE: u64 = 1024 * 1024;

pub struct TextFile {
    pub name: String,
    pub text: String,
}

/// The error is a sentence for the user.
pub fn read(path: &Path) -> Result<TextFile, String> {
    let name = match path.file_name() {
        Some(name) => name.to_string_lossy().into_owned(),
        None => path.display().to_string(),
    };
    let bytes = read_bytes(path).map_err(|error| format!("Could not read {name}: {error}."))?;
    if bytes.len() as u64 > MAX_SIZE {
        return Err(format!("{name} is larger than 1 MB."));
    }
    let text = decode(&bytes).ok_or_else(|| format!("{name} is not a text file."))?;
    if text.is_empty() {
        return Err(format!("{name} is empty."));
    }
    Ok(TextFile { name, text })
}

/// Stops just past the limit, however large the file is.
fn read_bytes(path: &Path) -> io::Result<Vec<u8>> {
    let mut bytes = vec![];
    File::open(path)?
        .take(MAX_SIZE + 1)
        .read_to_end(&mut bytes)?;
    Ok(bytes)
}

/// `None` if it isn't text.
fn decode(bytes: &[u8]) -> Option<String> {
    let (encoding, mark) = Encoding::for_bom(bytes).unwrap_or((UTF_8, 0));
    let bytes = &bytes[mark..];
    let text = match encoding.decode_without_bom_handling_and_without_replacement(bytes) {
        Some(text) => text,
        // Older editors on Windows write this. Every byte means something in it.
        None if mark == 0 => WINDOWS_1252.decode_without_bom_handling(bytes).0,
        None => return None,
    };
    // Programs and pictures have these, and text doesn't.
    (!text.contains('\0')).then(|| text.into_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_the_encodings_that_editors_write() {
        for bytes in [
            "é漢\n".as_bytes(),
            b"\xef\xbb\xbf\xc3\xa9\xe6\xbc\xa2\n",
            b"\xff\xfe\xe9\x00\x22\x6f\x0a\x00",
            b"\xfe\xff\x00\xe9\x6f\x22\x00\x0a",
        ] {
            assert_eq!(decode(bytes).as_deref(), Some("é漢\n"), "{bytes:?}");
        }
        assert_eq!(decode(b"caf\xe9 \x96 1").as_deref(), Some("café – 1"));
        assert_eq!(decode(b"\x7fELF\x02\x00\x00"), None);
        // Half a character.
        assert_eq!(decode(b"\xff\xfe\xe9"), None);
    }

    #[test]
    fn says_why_a_file_cannot_be_sent() {
        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().join("a.cfg");
        let problem = || read(&path).err();
        assert!(problem().unwrap().starts_with("Could not read a.cfg: "));
        for (bytes, expected) in [
            (vec![], Some("a.cfg is empty.")),
            (vec![0; 10], Some("a.cfg is not a text file.")),
            (vec![b'x'; 1024 * 1024], None),
            (
                vec![b'x'; 1024 * 1024 + 1],
                Some("a.cfg is larger than 1 MB."),
            ),
        ] {
            std::fs::write(&path, bytes).unwrap();
            assert_eq!(problem().as_deref(), expected);
        }
    }
}
