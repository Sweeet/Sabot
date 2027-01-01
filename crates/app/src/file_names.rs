//! Names for the files that hold a session's output.

use std::path::PathBuf;

use jiff::ZonedDateTime;

/// Most systems allow 255 bytes, and a number and an ending are added.
const LONGEST: usize = 200;

/// What a name can say about a session.
#[derive(Clone, Debug, Default)]
pub struct Labels {
    /// `None` for a session that isn't saved.
    pub session: Option<String>,
    /// From the outermost folder to the one that the session is in.
    pub folders: Vec<String>,
    /// For a local shell, its name.
    pub address: String,
}

/// Fills in a pattern such as `{folder}/{session} {date}`. The result is a path without an ending,
/// and can't lead out of the folder it is used in.
pub fn from_pattern(pattern: &str, labels: &Labels, now: &ZonedDateTime) -> PathBuf {
    // What a value contains must not make a folder.
    let value = |text: &str| text.replace(['/', '\\'], "-");
    let mut name = String::new();
    let mut rest = pattern;
    while let Some((before, after)) = rest.split_once('{') {
        name.push_str(before);
        let Some((variable, after)) = after.split_once('}') else {
            rest = after;
            break;
        };
        match variable {
            "session" => name.push_str(&value(labels.session.as_ref().unwrap_or(&labels.address))),
            "folder" => {
                let folders: Vec<_> = labels.folders.iter().map(|name| value(name)).collect();
                name.push_str(&folders.join("/"));
            }
            "address" => name.push_str(&value(&labels.address)),
            "date" => name.push_str(&date(now)),
            "time" => name.push_str(&time(now)),
            // The settings don't allow others.
            _ => {}
        }
        rest = after;
    }
    name.push_str(rest);
    let name = name.strip_suffix(".log").unwrap_or(&name);
    let path: PathBuf = (name.split(['/', '\\']).map(clean))
        .filter(|part| !part.is_empty())
        .collect();
    match path.as_os_str().is_empty() {
        true => "session".into(),
        false => path,
    }
}

/// For the output that a tab holds, without an ending.
pub fn for_output(labels: &Labels, now: &ZonedDateTime) -> String {
    let session = labels.session.as_deref().unwrap_or_default();
    let (address, date, time) = (&labels.address, date(now), time(now));
    clean(&format!("{session} {address} {date} {time}"))
}

/// For the output of several tabs, without an ending.
pub fn for_all_output(now: &ZonedDateTime) -> String {
    format!("Sabot output {} {}", date(now), time(now))
}

fn date(now: &ZonedDateTime) -> String {
    now.strftime("%Y-%m-%d").to_string()
}

fn time(now: &ZonedDateTime) -> String {
    now.strftime("%H-%M-%S").to_string()
}

/// Turns text into the name of one file or folder that every system allows. Can be empty.
fn clean(text: &str) -> String {
    let mut name: String = text
        .chars()
        .map(|char| match char {
            '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|' => '-',
            char if char.is_control() => '-',
            char => char,
        })
        .collect();
    name.truncate(name.floor_char_boundary(LONGEST));
    // A dot at the start hides a file, and Windows drops dots and spaces at the end.
    let name = name
        .trim_start_matches(|char: char| char.is_whitespace() || matches!(char, '.' | '-'))
        .trim_end_matches(|char: char| char.is_whitespace() || char == '.');
    // Windows keeps these for devices, whatever their ending is.
    let stem = name.split('.').next().unwrap_or_default().trim_end();
    let upper = stem.to_ascii_uppercase();
    let numbered = (upper.strip_prefix("COM")).or_else(|| upper.strip_prefix("LPT"));
    let is_device = matches!(&*upper, "CON" | "PRN" | "AUX" | "NUL")
        || numbered.is_some_and(|number| number.chars().count() == 1);
    match is_device {
        true => format!("{stem}-{}", &name[stem.len()..]),
        false => name.into(),
    }
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use super::*;

    fn now() -> ZonedDateTime {
        "2027-01-02T03:04:05[UTC]".parse().unwrap()
    }

    fn labels(session: Option<&str>, folders: &[&str], address: &str) -> Labels {
        Labels {
            session: session.map(Into::into),
            folders: folders.iter().map(|name| (*name).into()).collect(),
            address: address.into(),
        }
    }

    #[test]
    fn patterns_are_filled_in() {
        let saved = labels(Some("rtr-1"), &["Lab", "Rack 2"], "192.0.2.1");
        let unsaved = labels(None, &[], "[2001:db8::1]:2222");
        for (pattern, labels, expected) in [
            (
                "{session} {date} {time}",
                &saved,
                "rtr-1 2027-01-02 03-04-05",
            ),
            (
                "{session} {date} {time}",
                &unsaved,
                "[2001-db8--1]-2222 2027-01-02 03-04-05",
            ),
            (
                "{folder}/{session}/{address} {date}.log",
                &saved,
                "Lab/Rack 2/rtr-1/192.0.2.1 2027-01-02",
            ),
            ("{folder}/{date}", &unsaved, "2027-01-02"),
            (r"logs\{date}", &saved, "logs/2027-01-02"),
        ] {
            let expected: PathBuf = expected.split('/').collect();
            assert_eq!(from_pattern(pattern, labels, &now()), expected, "{pattern}");
        }
    }

    #[test]
    fn names_work_on_every_system() {
        let long = "漢".repeat(200);
        for (address, expected) in [
            ("/dev/ttyUSB0", "dev-ttyUSB0"),
            ("COM3", "COM3-"),
            ("com3.x", "com3-.x"),
            ("COM30", "COM30"),
            ("nul", "nul-"),
            ("..", "session"),
            ("../../etc", "etc"),
            ("a\"<>|?*\n.", "a-------"),
            ("", "session"),
            (&long, &long[..198]),
        ] {
            let labels = labels(None, &[], address);
            let name = from_pattern("{address}", &labels, &now());
            assert_eq!(name, Path::new(expected), "{address:?}");
        }
        let evil = labels(Some("../up"), &["..", "/", "a/b"], "x");
        let path = from_pattern("../{folder}/{session}", &evil, &now());
        assert_eq!(path, ["a-b", "up"].iter().collect::<PathBuf>());
    }

    #[test]
    fn saved_output_says_where_it_is_from() {
        let name = for_output(&labels(Some("rtr-1"), &[], "192.0.2.1:23"), &now());
        assert_eq!(name, "rtr-1 192.0.2.1-23 2027-01-02 03-04-05");
        let name = for_output(&labels(None, &[], "192.0.2.1"), &now());
        assert_eq!(name, "192.0.2.1 2027-01-02 03-04-05");
        assert_eq!(for_all_output(&now()), "Sabot output 2027-01-02 03-04-05");
    }
}
