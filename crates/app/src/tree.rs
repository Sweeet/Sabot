//! The saved sessions in the order they are shown, and the filter.

use std::collections::{HashMap, HashSet};

use gpui::SharedString;
use settings::{Mark, Protocol, Sessions};

use crate::mark;

/// Prepared once after each change, so that filtering only compares text.
#[derive(Default)]
pub struct Tree {
    folders: Vec<Node>,
    sessions: Vec<Node>,
    /// What each folder holds, in order. `None` stands for the top.
    inside: HashMap<Option<SharedString>, Inside>,
    /// All sessions in order, whatever folder they are in.
    by_name: Vec<usize>,
}

/// A session that was looked for by name or address.
#[derive(Clone, Debug)]
pub struct Found {
    pub id: SharedString,
    pub name: SharedString,
    pub address: SharedString,
    /// The names of its folders, from the top.
    pub place: SharedString,
    /// How it connects.
    pub label: &'static str,
    /// Its name or address is the whole text that was looked for.
    pub exact: bool,
}

#[derive(Default)]
struct Inside {
    folders: Vec<usize>,
    sessions: Vec<usize>,
}

struct Node {
    id: SharedString,
    name: SharedString,
    parent: Option<SharedString>,
    /// Everything that the filter looks at, in lower case.
    words: String,
    label: &'static str,
    details: SharedString,
    address: SharedString,
    place: SharedString,
    mark: Option<Mark>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Row {
    pub id: SharedString,
    pub name: SharedString,
    /// The folder that it is in.
    pub parent: Option<SharedString>,
    pub depth: usize,
    /// Its own color, or the one that it gets from a folder around it.
    pub mark: Option<Mark>,
    pub kind: Kind,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Kind {
    Folder {
        open: bool,
    },
    Session {
        /// How it connects.
        label: &'static str,
        /// The address, and the notes below it.
        details: SharedString,
    },
}

impl Tree {
    pub fn new(saved: &Sessions) -> Self {
        let mut tree = Self::default();
        let parents: HashMap<&str, _> = (saved.folders.iter())
            .map(|folder| (folder.id.as_str(), folder))
            .collect();
        let mut paths = HashMap::new();
        for folder in &saved.folders {
            let way_up = std::iter::successors(Some(folder), |folder| {
                parents.get(folder.parent.as_deref()?).copied()
            });
            let way_up = way_up.take(parents.len());
            let marked = way_up.clone().find_map(|folder| folder.settings.mark);
            let path = way_up.map(|folder| &*folder.name);
            let mut names = path.collect::<Vec<_>>();
            let path = names.join("\n").to_lowercase();
            names.reverse();
            let place = SharedString::from(names.join(" / "));
            paths.insert(folder.id.as_str(), (path.clone(), place));
            tree.folders.push(Node {
                id: folder.id.clone().into(),
                name: folder.name.clone().into(),
                parent: folder.parent.clone().map(Into::into),
                words: path,
                label: "",
                details: SharedString::default(),
                address: SharedString::default(),
                place: SharedString::default(),
                mark: mark::shown(marked),
            });
        }
        let mut inherited = HashMap::new();
        for session in &saved.sessions {
            let folder = session.folder.as_deref();
            let (path, place) = (folder.and_then(|folder| paths.get(folder)))
                .cloned()
                .unwrap_or_default();
            // The folders' settings are put together once, not for each session in them.
            let inherited = inherited
                .entry(folder)
                .or_insert_with(|| saved.inherited(folder, None).settings);
            let own = &session.settings;
            let user = own.user.as_deref().or(inherited.user.as_deref());
            let protocol = own.protocol.or(inherited.protocol).unwrap_or_default();
            let words = [
                &*session.name,
                &session.address,
                user.unwrap_or_default(),
                &session.notes,
            ]
            .join("\n");
            let mut details = session.address.clone();
            if !session.notes.is_empty() {
                details = format!("{details}\n{}", session.notes);
            }
            tree.sessions.push(Node {
                id: session.id.clone().into(),
                name: session.name.clone().into(),
                parent: session.folder.clone().map(Into::into),
                words: words.to_lowercase() + "\n" + &path,
                label: label(protocol),
                details: details.into(),
                address: session.address.clone().into(),
                place,
                mark: mark::shown(own.mark.or(inherited.mark)),
            });
        }
        for index in in_order(&tree.folders) {
            let parent = tree.folders[index].parent.clone();
            tree.inside.entry(parent).or_default().folders.push(index);
        }
        tree.by_name = in_order(&tree.sessions);
        for index in &tree.by_name {
            let parent = tree.sessions[*index].parent.clone();
            tree.inside.entry(parent).or_default().sessions.push(*index);
        }
        tree
    }

    /// The sessions that have all words of the text, like the filter, but the best ones first and
    /// without folders.
    pub fn find(&self, text: &str, most: usize) -> Vec<Found> {
        let text = text.trim().to_lowercase();
        let words: Vec<&str> = text.split_whitespace().collect();
        // Exactly this, names that start with it, names with all words in them, and the rest.
        let mut ranks: [Vec<&Node>; 4] = Default::default();
        for node in self.by_name.iter().map(|index| &self.sessions[*index]) {
            if !words.iter().all(|word| node.words.contains(word)) {
                continue;
            }
            let mut lines = node.words.split('\n');
            let (name, address) = (lines.next().unwrap_or(""), lines.next().unwrap_or(""));
            ranks[if name == text || address == text {
                0
            } else if name.starts_with(&text) {
                1
            } else if words.iter().all(|word| name.contains(word)) {
                2
            } else {
                3
            }]
            .push(node);
        }
        let exact = ranks[0].len();
        let best = ranks.into_iter().flatten().take(most).enumerate();
        best.map(|(place, node)| Found {
            id: node.id.clone(),
            name: node.name.clone(),
            address: node.address.clone(),
            place: node.place.clone(),
            label: node.label,
            exact: place < exact,
        })
        .collect()
    }

    /// The rows to show. With a filter, only what has all of its words, and every folder is open.
    pub fn rows(&self, open: &HashSet<SharedString>, filter: &str) -> Vec<Row> {
        let filter = filter.to_lowercase();
        let words: Vec<&str> = filter.split_whitespace().collect();
        let mut rows = vec![];
        self.add_rows(None, 0, open, &words, &mut rows);
        rows
    }

    fn add_rows(
        &self,
        folder: Option<SharedString>,
        depth: usize,
        open: &HashSet<SharedString>,
        words: &[&str],
        rows: &mut Vec<Row>,
    ) {
        let Some(inside) = self.inside.get(&folder) else {
            return;
        };
        let matches = |node: &Node| words.iter().all(|word| node.words.contains(word));
        for folder in inside.folders.iter().map(|index| &self.folders[*index]) {
            let open_now = !words.is_empty() || open.contains(&folder.id);
            let place = rows.len();
            rows.push(Row {
                id: folder.id.clone(),
                name: folder.name.clone(),
                parent: folder.parent.clone(),
                depth,
                mark: folder.mark,
                kind: Kind::Folder { open: open_now },
            });
            if open_now {
                self.add_rows(Some(folder.id.clone()), depth + 1, open, words, rows);
            }
            if rows.len() == place + 1 && !matches(folder) {
                rows.pop();
            }
        }
        let sessions = inside.sessions.iter().map(|index| &self.sessions[*index]);
        rows.extend(sessions.filter(|node| matches(node)).map(|node| Row {
            id: node.id.clone(),
            name: node.name.clone(),
            parent: node.parent.clone(),
            depth,
            mark: node.mark,
            kind: Kind::Session {
                label: node.label,
                details: node.details.clone(),
            },
        }));
    }
}

pub fn label(protocol: Protocol) -> &'static str {
    match protocol {
        Protocol::Ssh => "SSH",
        Protocol::Telnet => "Telnet",
        Protocol::Serial => "Serial",
    }
}

/// Indexes, sorted by name.
fn in_order(nodes: &[Node]) -> Vec<usize> {
    let mut indexes: Vec<usize> = (0..nodes.len()).collect();
    indexes.sort_by_cached_key(|index| sort_key(&nodes[*index].name));
    indexes
}

/// Numbers come before letters, and sort by their value.
#[derive(Debug, PartialEq, Eq, PartialOrd, Ord)]
enum Part {
    /// How many digits there are, without zeros in front, and then the digits. That works for
    /// numbers of any length.
    Number(usize, String),
    Text(String),
}

/// The path and ID of every folder, in order.
pub fn folder_paths(saved: &Sessions) -> Vec<(String, String)> {
    let mut folders: Vec<_> = (saved.folders.iter())
        .map(|folder| (saved.path(&folder.id).join(" / "), folder.id.clone()))
        .collect();
    folders.sort_by_cached_key(|(path, _)| sort_key(path));
    folders
}

/// Sorts `rtr-2` before `rtr-10`, and capitals like small letters.
pub fn sort_key(name: &str) -> impl Ord + use<> {
    let name = name.to_lowercase();
    let mut parts = vec![];
    let mut rest = name.as_str();
    while let Some(first) = rest.chars().next() {
        let is_number = first.is_ascii_digit();
        let end = rest.find(|char: char| char.is_ascii_digit() != is_number);
        let (part, after) = rest.split_at(end.unwrap_or(rest.len()));
        parts.push(if is_number {
            let digits = part.trim_start_matches('0');
            Part::Number(digits.len(), digits.into())
        } else {
            Part::Text(part.into())
        });
        rest = after;
    }
    // Names that differ only in zeros or capitals still have one order.
    (parts, name)
}

#[cfg(test)]
mod tests {
    use std::time::Instant;

    use settings::{Folder, SavedSession, SessionSettings};

    use super::*;

    fn folder(id: &str, parent: Option<&str>) -> Folder {
        Folder {
            id: id.into(),
            name: id.to_uppercase(),
            parent: parent.map(Into::into),
            ..Folder::default()
        }
    }

    fn session(name: &str, folder: Option<&str>, address: &str) -> SavedSession {
        SavedSession {
            id: name.into(),
            name: name.into(),
            folder: folder.map(Into::into),
            address: address.into(),
            ..SavedSession::default()
        }
    }

    fn example() -> Sessions {
        let mut server = session("server", None, "web.example");
        server.notes = "Runs the Backups".into();
        server.settings = SessionSettings {
            user: Some("ops".into()),
            ..SessionSettings::default()
        };
        let mut rack = folder("rack", Some("lab"));
        rack.settings.user = Some("NOC".into());
        rack.settings.protocol = Some(Protocol::Telnet);
        Sessions {
            folders: vec![folder("lab", None), rack, folder("core", None)],
            sessions: vec![
                session("rtr-10", Some("rack"), "192.0.2.10"),
                session("Rtr-2", Some("rack"), "192.0.2.2"),
                server,
                session("switch", Some("lab"), "192.0.2.30"),
            ],
            ..Sessions::default()
        }
    }

    /// Names, indented by their depth.
    fn shown(tree: &Tree, open: &[&'static str], filter: &str) -> Vec<String> {
        let open = open.iter().map(|id| SharedString::from(*id)).collect();
        (tree.rows(&open, filter).iter())
            .map(|row| " ".repeat(row.depth) + &row.name)
            .collect()
    }

    #[test]
    fn folders_come_first_and_numbers_sort_by_value() {
        let tree = Tree::new(&example());
        assert_eq!(shown(&tree, &[], ""), ["CORE", "LAB", "server"]);
        assert_eq!(
            shown(&tree, &["lab", "rack"], ""),
            [
                "CORE", "LAB", " RACK", "  Rtr-2", "  rtr-10", " switch", "server"
            ]
        );
        // An open folder in a closed one.
        assert_eq!(shown(&tree, &["rack"], ""), ["CORE", "LAB", "server"]);

        let mut names = ["b", "a10", "A2", "a02", "a", "10", "9", "a2b"];
        names.sort_by_cached_key(|name| sort_key(name));
        assert_eq!(names, ["9", "10", "a", "a02", "A2", "a2b", "a10", "b"]);
    }

    #[test]
    fn every_word_of_the_filter_has_to_match() {
        let tree = Tree::new(&example());
        let everything = ["LAB", " RACK", "  Rtr-2", "  rtr-10"];
        for (filter, expected) in [
            ("RTR", &everything[..]),
            ("rack rtr", &everything),
            ("rtr 2.10 lab", &["LAB", " RACK", "  rtr-10"]),
            ("backups", &["server"]),
            ("ops web", &["server"]),
            // A folder without any session in it can be found too.
            ("core", &["CORE"]),
            ("switch rack", &[]),
            // The folder has the user name.
            ("noc", &everything),
            ("  ", &["CORE", "LAB", "server"]),
        ] {
            assert_eq!(shown(&tree, &[], filter), expected, "{filter:?}");
        }
    }

    #[test]
    fn rows_show_the_protocol_that_the_folder_has() {
        let mut saved = example();
        saved.sessions[1].settings.protocol = Some(Protocol::Ssh);
        let rows = Tree::new(&saved).rows(&HashSet::new(), "rtr");
        let labels: Vec<_> = (rows.iter())
            .filter_map(|row| match row.kind {
                Kind::Session { label, .. } => Some(label),
                Kind::Folder { .. } => None,
            })
            .collect();
        assert_eq!(labels, ["SSH", "Telnet"]);
    }

    #[test]
    fn rows_have_the_nearest_color() {
        let mut saved = example();
        let marks = |saved: &Sessions| -> Vec<_> {
            let rows = Tree::new(saved).rows(&HashSet::new(), "lab");
            rows.into_iter().map(|row| row.mark).collect()
        };
        // Nothing is marked until somebody chooses a color. The rows are Lab, Rack, two sessions
        // in it, and one in Lab.
        assert_eq!(marks(&saved), [None; 5]);
        saved.folders[0].settings.mark = Some(Mark::Red);
        assert_eq!(marks(&saved), [Some(Mark::Red); 5]);
        saved.folders[1].settings.mark = Some(Mark::None);
        saved.sessions[0].settings.mark = Some(Mark::Green);
        let (red, green) = (Some(Mark::Red), Some(Mark::Green));
        assert_eq!(marks(&saved), [red, None, None, green, red]);
    }

    /// Fast enough to do it again for each key, which leaves no gap while typing.
    #[test]
    #[ignore = "speed check"]
    fn speed_of_filtering() {
        let folders = (0..100).map(|index| folder(&format!("site {index}"), None));
        let sessions = (0..10_000).map(|index| {
            let site = format!("site {}", index % 100);
            let address = format!("192.0.2.{}", index % 250);
            session(&format!("device-{index}"), Some(&site), &address)
        });
        let saved = Sessions {
            folders: folders.collect(),
            sessions: sessions.collect(),
            ..Sessions::default()
        };
        let started = Instant::now();
        let tree = Tree::new(&saved);
        println!("preparing 10,000 sessions: {:?}", started.elapsed());
        let fastest = (0..20)
            .map(|_| {
                let started = Instant::now();
                assert_eq!(tree.rows(&HashSet::new(), "device site 999").len(), 29);
                started.elapsed()
            })
            .min()
            .unwrap();
        println!("filtering 10,000 sessions: {fastest:?}");
        assert!(fastest.as_millis() < 8, "{fastest:?}");
        // The box in the title bar.
        let finding = (0..20).map(|_| {
            let started = Instant::now();
            assert_eq!(tree.find("device", 8).len(), 8);
            started.elapsed()
        });
        let fastest = finding.min().unwrap();
        println!("finding the best of 10,000 sessions: {fastest:?}");
        assert!(fastest.as_millis() < 8, "{fastest:?}");
    }
}
