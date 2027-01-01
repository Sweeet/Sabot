//! A folder of a device in the order and the words that people read.

use std::cmp::Reverse;
use std::time::{Duration, SystemTime};

use engine::{Entry, Kind, RemotePath, Summary, shown};
use gpui::SharedString;
use jiff::tz::TimeZone;
use jiff::{Timestamp, ZonedDateTime};

use crate::tree::sort_key;

/// An entry of the folder, with its texts.
pub struct Item {
    pub entry: Entry,
    pub name: SharedString,
    pub size: SharedString,
    pub modified: SharedString,
    pub details: SharedString,
}

/// Such as "3 files uploaded, 1 failed".
pub fn outcome(summary: &Summary, what: &str, is_upload: bool) -> String {
    let files = |count| match count {
        1 => "1 file".into(),
        count => format!("{count} files"),
    };
    let done = if is_upload { "uploaded" } else { "downloaded" };
    let (skipped, failed) = (summary.skipped, summary.failed.len());
    if (summary.copied, skipped, failed) == (1, 0, 0) {
        return format!("{what} {done}");
    }
    let mut text = format!("{} {done}", files(summary.copied));
    if skipped > 0 {
        text = format!("{text}, {skipped} skipped");
    }
    if failed > 0 {
        text = format!("{text}, {failed} failed");
    }
    text
}

/// A path as people type it: from the top, from the home folder with `~`, or from the folder that
/// is shown.
pub fn typed_folder(typed: &str, shown: &RemotePath, home: &RemotePath) -> RemotePath {
    let typed = typed.trim();
    // What is shown may have bytes that are no text.
    if typed.is_empty() || typed == shown.to_string() {
        return shown.clone();
    }
    match typed.strip_prefix('~') {
        Some("") => return home.clone(),
        Some(rest) if rest.starts_with('/') => return home.join(rest.trim_start_matches('/')),
        _ => {}
    }
    if typed == ".." {
        return shown.parent().unwrap_or_else(|| shown.clone());
    }
    // Some devices have drives, such as `flash:`.
    if typed.starts_with('/') || typed.contains(':') {
        return typed.into();
    }
    shown.join(typed)
}

/// Folders first, and numbers in names by value.
pub fn items(entries: Vec<Entry>, zone: &TimeZone) -> Vec<Item> {
    let now = Timestamp::now().to_zoned_datetime(zone.clone());
    let mut items: Vec<Item> = (entries.into_iter())
        .map(|entry| {
            let name = shown(&entry.name);
            let size = entry.size.filter(|_| entry.kind != Kind::Folder);
            let when = (entry.modified).and_then(|time| local_time(time, zone));
            let mut details = name.clone();
            if entry.link {
                details += "\nLink";
            }
            if let Some(size) = size {
                details += &format!("\n{}", exact_size(size));
            }
            if let Some(when) = &when {
                details += &format!("\nChanged {}", when.strftime("%Y-%m-%d %H:%M"));
            }
            Item {
                name: name.into(),
                size: size.map(size_text).unwrap_or_default().into(),
                modified: when
                    .map(|when| short_time(&when, &now))
                    .unwrap_or_default()
                    .into(),
                details: details.into(),
                entry,
            }
        })
        .collect();
    items.sort_by_cached_key(|item| {
        (
            Reverse(item.entry.kind == Kind::Folder),
            sort_key(&item.name),
        )
    });
    items
}

fn local_time(time: SystemTime, zone: &TimeZone) -> Option<ZonedDateTime> {
    Some(
        Timestamp::try_from(time)
            .ok()?
            .to_zoned_datetime(zone.clone()),
    )
}

/// Without the year or the time, whichever says less.
fn short_time(time: &ZonedDateTime, now: &ZonedDateTime) -> String {
    let format = match time.year() == now.year() {
        true => "%b %-d, %H:%M",
        false => "%b %-d, %Y",
    };
    time.strftime(format).to_string()
}

pub fn size_text(bytes: u64) -> String {
    if bytes < 1000 {
        return format!("{bytes} B");
    }
    let mut size = bytes as f64;
    let mut unit = "B";
    for larger in ["KB", "MB", "GB", "TB"] {
        // What would be rounded to 1000 belongs to the next unit.
        if size < 999.5 {
            break;
        }
        (size, unit) = (size / 1000., larger);
    }
    match size < 9.95 {
        true => format!("{size:.1} {unit}"),
        false => format!("{size:.0} {unit}"),
    }
}

/// For people who compare it with what another tool says.
fn exact_size(bytes: u64) -> String {
    let digits = bytes.to_string();
    let mut text = String::new();
    for (place, digit) in digits.char_indices() {
        if place > 0 && (digits.len() - place).is_multiple_of(3) {
            text.push(',');
        }
        text.push(digit);
    }
    match bytes {
        1 => "1 byte".into(),
        _ => format!("{text} bytes"),
    }
}

/// The average, once there is something to say.
pub fn speed(copied: u64, took: Duration) -> Option<String> {
    (copied > 0 && took >= Duration::from_secs(1)).then(|| {
        format!(
            "{}/s",
            size_text((copied as f64 / took.as_secs_f64()) as u64)
        )
    })
}

#[cfg(test)]
mod tests {
    use engine::FileError;

    use super::*;

    #[test]
    fn folders_come_first_and_names_say_what_they_are() {
        let time = |text: &str| {
            let seconds = text.parse::<Timestamp>().unwrap().as_second();
            SystemTime::UNIX_EPOCH + Duration::from_secs(seconds as u64)
        };
        let entry = |name: &str, kind, size, modified: &str| Entry {
            name: name.into(),
            kind,
            link: name == "latest",
            size: Some(size),
            modified: Some(time(modified)),
        };
        let now = Timestamp::now().to_zoned_datetime(TimeZone::UTC).year();
        let items = items(
            vec![
                entry("log-10", Kind::File, 1_234_567, "2001-02-03T04:05:06Z"),
                entry("log-9", Kind::File, 1, &format!("{now}-01-01T00:00:00Z")),
                entry("latest", Kind::Folder, 4096, "2001-02-03T04:05:06Z"),
                entry("Config", Kind::Folder, 4096, "2001-02-03T04:05:06Z"),
            ],
            &TimeZone::UTC,
        );
        let texts: Vec<_> = (items.iter())
            .map(|item| (&*item.name, &*item.size, &*item.modified))
            .collect();
        assert_eq!(
            texts,
            [
                ("Config", "", "Feb 3, 2001"),
                ("latest", "", "Feb 3, 2001"),
                ("log-9", "1 B", "Jan 1, 00:00"),
                ("log-10", "1.2 MB", "Feb 3, 2001"),
            ]
        );
        assert_eq!(&*items[1].details, "latest\nLink\nChanged 2001-02-03 04:05");
        assert_eq!(
            &*items[3].details,
            "log-10\n1,234,567 bytes\nChanged 2001-02-03 04:05"
        );
    }

    #[test]
    fn the_outcome_counts_what_went_wrong() {
        let outcome = |copied, skipped, failed| {
            let summary = Summary {
                copied,
                skipped,
                failed: vec![("a".into(), FileError::Cancelled); failed],
                first: None,
            };
            outcome(&summary, "a.txt", copied != 3)
        };
        assert_eq!(outcome(1, 0, 0), "a.txt uploaded");
        assert_eq!(outcome(3, 0, 0), "3 files downloaded");
        assert_eq!(outcome(1, 2, 1), "1 file uploaded, 2 skipped, 1 failed");
        assert_eq!(outcome(0, 1, 0), "0 files uploaded, 1 skipped");
    }

    #[test]
    fn sizes_are_short() {
        for (bytes, text) in [
            (0, "0 B"),
            (999, "999 B"),
            (1000, "1.0 KB"),
            (9_949, "9.9 KB"),
            (9_950, "10 KB"),
            (999_499, "999 KB"),
            (999_500, "1.0 MB"),
            (5_000_000_000_000_000, "5000 TB"),
        ] {
            assert_eq!(size_text(bytes), text);
        }
        assert_eq!(exact_size(1), "1 byte");
        assert_eq!(exact_size(999), "999 bytes");
        assert_eq!(speed(5000, Duration::from_millis(900)), None);
        assert_eq!(speed(5000, Duration::from_secs(2)).unwrap(), "2.5 KB/s");
    }

    #[test]
    fn paths_can_be_typed_in_every_way() {
        let (shown, home) = (
            RemotePath::from("/var/log"),
            RemotePath::from("/home/admin"),
        );
        for (typed, folder) in [
            ("/etc", "/etc"),
            (" ~ ", "/home/admin"),
            ("~/keys", "/home/admin/keys"),
            ("old", "/var/log/old"),
            ("~old", "/var/log/~old"),
            ("..", "/var"),
            ("flash:", "flash:"),
            ("", "/var/log"),
        ] {
            assert_eq!(
                typed_folder(typed, &shown, &home),
                folder.into(),
                "{typed:?}"
            );
        }
        // The text has lost what the name really is.
        let shown = RemotePath::from(b"/caf\xe9".to_vec());
        assert_eq!(typed_folder(&shown.to_string(), &shown, &home), shown);
    }
}
