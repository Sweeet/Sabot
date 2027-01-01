//! Reading the output of `ls -la`, for devices without SFTP.

use super::path::is_name;
use super::{Entry, Kind};

const MONTHS: [&[u8]; 12] = [
    b"Jan", b"Feb", b"Mar", b"Apr", b"May", b"Jun", b"Jul", b"Aug", b"Sep", b"Oct", b"Nov", b"Dec",
];

/// Lines that are not about a file are left out, such as the total. A link has [`Kind::Other`],
/// because the line doesn't say what it leads to.
pub(super) fn parse(output: &[u8]) -> Vec<Entry> {
    let lines = output.split(|&byte| byte == b'\n');
    lines.filter_map(parse_line).collect()
}

/// Whether this came from an `ls -la`, which always shows the folder itself.
pub(super) fn is_listing(output: &[u8]) -> bool {
    let mut lines = output.split(|&byte| byte == b'\n');
    lines.any(|line| line.starts_with(b"d") && line.trim_ascii_end().ends_with(b" ."))
}

fn parse_line(line: &[u8]) -> Option<Entry> {
    let line = line.strip_suffix(b"\r").unwrap_or(line);
    let words = words(line);
    let mode = words.first()?.1;
    let is_mode = mode.len() >= 10 && mode[1..10].iter().all(|byte| b"rwxsStTl-".contains(byte));
    if !is_mode {
        return None;
    }
    // A group can have spaces in its name, so the date is what shows where the columns are.
    let date = (2..words.len()).find(|&at| starts_date(&words[at..]).is_some())?;
    let date_words = starts_date(&words[date..])?;
    let size = number(words[date - 1].1);
    let (last_start, last) = *words.get(date + date_words - 1)?;
    // Exactly one space, because a name can start with more.
    let mut name = line.get(last_start + last.len() + 1..)?;
    let link = mode[0] == b'l';
    if link {
        let arrow = name.windows(4).position(|part| part == b" -> ");
        name = &name[..arrow.unwrap_or(name.len())];
    }
    if !is_name(name) {
        return None;
    }
    let kind = match mode[0] {
        b'-' => Kind::File,
        b'd' => Kind::Folder,
        _ => Kind::Other,
    };
    Some(Entry {
        name: name.into(),
        kind,
        link,
        size: size.filter(|_| kind == Kind::File),
        modified: None,
    })
}

/// The words of a line, with where each starts.
fn words(line: &[u8]) -> Vec<(usize, &[u8])> {
    let mut words = vec![];
    let mut start = None;
    for (at, byte) in line.iter().chain(b" ").enumerate() {
        match (byte, start) {
            (b' ' | b'\t', Some(from)) => {
                words.push((from, &line[from..at]));
                start = None;
            }
            (b' ' | b'\t', None) => {}
            (_, None) => start = Some(at),
            _ => {}
        }
    }
    words
}

/// How many words the date has that starts here: `Jan 1 12:00`, `Jan 1 2024` or
/// `2024-01-01 12:00`.
fn starts_date(words: &[(usize, &[u8])]) -> Option<usize> {
    let word = |at: usize| words.get(at).map(|(_, word)| *word);
    let is_time = |word: &[u8]| word.contains(&b':') || number(word).is_some();
    if MONTHS.contains(&word(0)?) {
        let day = number(word(1)?)?;
        return ((1..=31).contains(&day) && is_time(word(2)?)).then_some(3);
    }
    let mut parts = word(0)?.split(|&byte| byte == b'-');
    let is_date = word(0)?.len() == 10 && parts.by_ref().filter_map(number).count() == 3;
    (is_date && word(1)?.contains(&b':')).then_some(2)
}

fn number(word: &[u8]) -> Option<u64> {
    if !word.iter().all(u8::is_ascii_digit) {
        return None;
    }
    std::str::from_utf8(word).ok()?.parse().ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_what_different_systems_print() {
        let output = b"total 48\r
drwxr-xr-x    2 root     root          4096 Jan  1 00:00 .
drwxr-xr-x    2 root     root          4096 Jan  1 00:00 ..
-rw-r--r--+   1 joe      domain users   220 Mar 31  2024 run.cfg
-rw-r--r--@   1 joe  staff     18 Dec 30 09:15   two  spaces \n\
lrwxrwxrwx    1 root     root             7 Jan  1 00:00 bin -> usr/bin
crw-rw-rw-    1 root     root        1,   3 Jan  1 00:00 null
drwxrwx--x    3 root     sdcard_rw     4096 2026-12-30 10:00 May 1 2024 x
-rw-r--r--    1 0 0 5000000000 Feb 29 2024 \xff.bin
ls: cannot open 'x'
-rw-r--r--    1 0 0 1 Feb 29 2024 ../../evil
";
        assert!(is_listing(output));
        let entries = parse(output);
        let found: Vec<_> = (entries.iter())
            .map(|entry| (&entry.name[..], entry.kind, entry.link, entry.size))
            .collect();
        assert_eq!(
            found,
            [
                (&b"run.cfg"[..], Kind::File, false, Some(220)),
                (b"  two  spaces ", Kind::File, false, Some(18)),
                (b"bin", Kind::Other, true, None),
                (b"null", Kind::Other, false, None),
                (b"May 1 2024 x", Kind::Folder, false, None),
                (b"\xff.bin", Kind::File, false, Some(5_000_000_000)),
            ]
        );
    }

    #[test]
    fn other_output_is_not_a_listing() {
        for output in [
            "",
            "% Invalid input detected at '^' marker.\n",
            "Directory of flash:/\n\n  1  -rw-   4096  Jan 1 2024 00:00:00 +00:00  a.cfg\n",
            "total 0\n",
        ] {
            assert!(!is_listing(output.as_bytes()));
            assert!(parse(output.as_bytes()).is_empty(), "{output}");
        }
    }
}
