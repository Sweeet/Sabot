//! Lists of words and regexes that stand out in the terminal.

use std::collections::BTreeMap;

use regex::RegexBuilder;
use serde::{Deserialize, Deserializer, Serialize, Serializer, de};

use crate::Color;

/// The starter lists, written like a user's own.
const STARTER: &str = include_str!("highlights.toml");

/// The names of the starter lists, in the order in which they are on at first.
pub const STARTER_LISTS: [&str; 3] = ["Interface states", "Errors", "TL1"];

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields, try_from = "Written")]
pub struct Highlights {
    /// The lists that are on. Where two match the same text, the first one counts.
    pub on: Vec<String>,
    /// The user's own lists. One with the name of a starter list replaces it.
    pub lists: BTreeMap<String, Vec<Highlight>>,
}

/// As it is in the file, before the names are checked.
#[derive(Deserialize)]
#[serde(default, deny_unknown_fields)]
struct Written {
    on: Vec<String>,
    lists: BTreeMap<String, Vec<Highlight>>,
}

impl Default for Written {
    fn default() -> Self {
        let Highlights { on, lists } = Highlights::default();
        Self { on, lists }
    }
}

impl Default for Highlights {
    fn default() -> Self {
        Self {
            on: STARTER_LISTS.map(Into::into).into(),
            lists: BTreeMap::new(),
        }
    }
}

impl TryFrom<Written> for Highlights {
    type Error = String;

    fn try_from(Written { on, lists }: Written) -> Result<Self, String> {
        let highlights = Self { on, lists };
        let unknown = (highlights.on.iter()).find(|name| !highlights.names().contains(name));
        match unknown {
            Some(name) => Err(format!("there is no list of highlights named \"{name}\"")),
            None => Ok(highlights),
        }
    }
}

impl Highlights {
    /// All lists, on or off: the starter lists and then the user's own.
    pub fn names(&self) -> Vec<&String> {
        let starter = starter_lists();
        let own = (self.lists.keys()).filter(|name| !starter.contains_key(*name));
        STARTER_LISTS
            .iter()
            .filter_map(|name| starter.get_key_value(*name).map(|(name, _)| name))
            .chain(own)
            .collect()
    }

    pub fn is_on(&self, name: &str) -> bool {
        self.on.iter().any(|on| on == name)
    }

    /// Turns a list on, after the others, or off.
    pub fn toggle(&mut self, name: &str) {
        if self.is_on(name) {
            self.on.retain(|on| on != name);
        } else {
            self.on.push(name.into());
        }
    }

    /// Everything in the lists that are on, the most important first.
    pub fn active(&self) -> impl Iterator<Item = &Highlight> {
        let list = |name| self.lists.get(name).or_else(|| starter_lists().get(name));
        self.on.iter().filter_map(list).flatten()
    }
}

fn starter_lists() -> &'static BTreeMap<String, Vec<Highlight>> {
    use std::sync::LazyLock;
    static LISTS: LazyLock<BTreeMap<String, Vec<Highlight>>> =
        LazyLock::new(|| toml::from_str(STARTER).expect("the starter lists are valid"));
    &LISTS
}

/// Some text to find, and how it looks.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(try_from = "WrittenHighlight", into = "WrittenHighlight")]
pub struct Highlight {
    pub find: Find,
    pub match_case: bool,
    /// `None` keeps the color of the text.
    pub color: Option<HighlightColor>,
    pub bold: bool,
    /// The color goes behind the text.
    pub reverse: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Find {
    /// Each of them is found where it isn't part of a longer word.
    Words(Vec<String>),
    Regex(String),
}

impl Default for Find {
    fn default() -> Self {
        Self::Words(vec![])
    }
}

/// As it is in the file.
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct WrittenHighlight {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    words: Option<Vec<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    regex: Option<String>,
    #[serde(default, skip_serializing_if = "is_off")]
    match_case: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    color: Option<HighlightColor>,
    #[serde(default, skip_serializing_if = "is_off")]
    bold: bool,
    #[serde(default, skip_serializing_if = "is_off")]
    reverse: bool,
}

fn is_off(on: &bool) -> bool {
    !on
}

impl From<Highlight> for WrittenHighlight {
    fn from(highlight: Highlight) -> Self {
        let (words, regex) = match highlight.find {
            Find::Words(words) => (Some(words), None),
            Find::Regex(regex) => (None, Some(regex)),
        };
        Self {
            words,
            regex,
            match_case: highlight.match_case,
            color: highlight.color,
            bold: highlight.bold,
            reverse: highlight.reverse,
        }
    }
}

impl TryFrom<WrittenHighlight> for Highlight {
    type Error = String;

    fn try_from(written: WrittenHighlight) -> Result<Self, String> {
        let find = match (written.words, written.regex) {
            (Some(words), None) if words.iter().all(|word| !word.trim().is_empty()) => {
                Find::Words(words)
            }
            (Some(_), None) => return Err("a highlight has an empty word".into()),
            (None, Some(regex)) => {
                check(&regex)?;
                Find::Regex(regex)
            }
            _ => return Err("a highlight needs either words or a regex".into()),
        };
        if written.color.is_none() && !written.bold && !written.reverse {
            let text = match &find {
                Find::Words(words) => words.first().map_or("", |word| word),
                Find::Regex(regex) => regex,
            };
            return Err(format!(
                "the highlight for \"{text}\" needs a color, bold or reverse"
            ));
        }
        Ok(Self {
            find,
            match_case: written.match_case,
            color: written.color,
            bold: written.bold,
            reverse: written.reverse,
        })
    }
}

/// Here, so that a mistake is reported with its line.
fn check(regex: &str) -> Result<(), String> {
    let ready = RegexBuilder::new(regex).size_limit(1 << 20).build();
    let wrong = match ready {
        Ok(ready) if ready.is_match("") => "it also matches nothing at all".into(),
        Ok(_) => return Ok(()),
        Err(regex::Error::CompiledTooBig(_)) => "it is too large".into(),
        // The last line says what is wrong. The ones before it draw where.
        Err(error) => {
            let error = error.to_string();
            let last = error.lines().last().unwrap_or_default();
            last.trim_start_matches("error: ").to_owned()
        }
    };
    Err(format!("the regex \"{regex}\" can't be used: {wrong}"))
}

/// Written as the name of one of the 16 terminal colors, or as `"#rrggbb"`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HighlightColor {
    /// In the order of [`Colors::named`](crate::Colors::named).
    Named(u8),
    Exact(Color),
}

const NAMES: [&str; 16] = [
    "black",
    "red",
    "green",
    "yellow",
    "blue",
    "magenta",
    "cyan",
    "white",
    "bright_black",
    "bright_red",
    "bright_green",
    "bright_yellow",
    "bright_blue",
    "bright_magenta",
    "bright_cyan",
    "bright_white",
];

impl Serialize for HighlightColor {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        match self {
            Self::Named(index) => NAMES[usize::from(*index)].serialize(serializer),
            Self::Exact(color) => color.serialize(serializer),
        }
    }
}

impl<'de> Deserialize<'de> for HighlightColor {
    fn deserialize<D: Deserializer<'de>>(value: D) -> Result<Self, D::Error> {
        let text = String::deserialize(value)?;
        if let Some(index) = NAMES.iter().position(|name| *name == text) {
            return Ok(Self::Named(index as u8));
        }
        Color::try_from(text)
            .map(Self::Exact)
            .map_err(|error| de::Error::custom(format!("{error}, and not a name such as \"red\"")))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_starter_lists_have_their_names() {
        let names: Vec<_> = starter_lists().keys().collect();
        let mut expected = STARTER_LISTS;
        expected.sort();
        assert_eq!(names, expected);
    }
}
