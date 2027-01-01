//! Keyword highlights and web addresses in the lines that are in view.

use std::collections::HashMap;
use std::ops::Range;
use std::sync::{Arc, LazyLock};
use std::time::{Duration, Instant};

use alacritty_terminal::Term;
use alacritty_terminal::grid::Dimensions;
use regex::Regex;
use regex_automata::meta;
use regex_automata::util::syntax;

use crate::find::{
    TOO_LARGE, describe_syntax, places, rows_in_view, text_of_line, top_of_view, whole_line,
};
use crate::{InvalidPattern, Rgb};

/// How long one screen may take. Lines that are left over come with the next one, because output
/// and typing have to wait meanwhile.
const TIME_FOR_ONE_SCREEN: Duration = Duration::from_millis(2);

/// Enough for hundreds of patterns, and small enough to be ready soon. A larger automaton also
/// takes longer for each character.
const MAX_BYTES: usize = 4 << 20;

/// Browsers and servers stop at about this length too.
const MAX_ADDRESS: usize = 2048;

/// Text to make stand out, and how.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Highlight {
    pub text: String,
    /// Otherwise the text is found where it isn't part of a longer word.
    pub regex: bool,
    pub match_case: bool,
    /// `None` keeps the color of the text.
    pub color: Option<HighlightColor>,
    pub bold: bool,
    /// Text in the color of the background, on the highlight's color.
    pub reverse: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HighlightColor {
    /// One of [`Palette::named`](crate::Palette::named), so it follows the theme.
    Named(u8),
    Exact(Rgb),
}

/// Highlights that are ready to use. Preparing them takes a moment, and clones share the result.
#[derive(Clone, Debug, Default)]
pub struct Highlights(Option<Arc<Prepared>>);

#[derive(Debug)]
struct Prepared {
    highlights: Vec<Highlight>,
    /// Looks for all of them at once.
    regex: meta::Regex,
}

/// What is wrong with one of the highlights.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct InvalidHighlight {
    /// `None` if it is all of them together.
    pub index: Option<usize>,
    pub reason: InvalidPattern,
}

impl Highlights {
    /// Where two overlap, the one that starts first wins, and then the one that comes first here.
    pub fn new(highlights: Vec<Highlight>) -> Result<Self, InvalidHighlight> {
        if highlights.is_empty() {
            return Ok(Self::default());
        }
        let invalid = |index, reason: String| InvalidHighlight {
            index,
            reason: InvalidPattern(reason),
        };
        let mut patterns = Vec::with_capacity(highlights.len());
        for (index, highlight) in highlights.iter().enumerate() {
            let text = match highlight.regex {
                true => highlight.text.clone(),
                false => whole_word(&highlight.text),
            };
            let config = syntax::Config::new().case_insensitive(!highlight.match_case);
            let pattern = syntax::parse_with(&text, &config)
                .map_err(|error| invalid(Some(index), describe_syntax(&error.to_string())))?;
            // It would match everywhere, before anything else can.
            if pattern.properties().minimum_len() == Some(0) {
                let reason = "it also matches nothing at all".into();
                return Err(invalid(Some(index), reason));
            }
            patterns.push(pattern);
        }
        let regex = meta::Builder::new()
            .configure(meta::Config::new().nfa_size_limit(Some(MAX_BYTES)))
            .build_many_from_hir(&patterns)
            .map_err(|_| invalid(None, TOO_LARGE.into()))?;
        Ok(Self(Some(Arc::new(Prepared { highlights, regex }))))
    }
}

/// A regex for text that isn't part of a longer word.
fn whole_word(text: &str) -> String {
    // The simple kind of word, without accents. The full kind is many times slower in lines that
    // have any character outside ASCII.
    let is_word = |char: Option<char>| char.is_some_and(|c| c.is_ascii_alphanumeric() || c == '_');
    let mut regex = regex::escape(text);
    if is_word(text.chars().next()) {
        regex.insert_str(0, r"(?-u:\b{start-half})");
    }
    if is_word(text.chars().next_back()) {
        regex.push_str(r"(?-u:\b{end-half})");
    }
    regex
}

/// A web address on the screen.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WebLink {
    /// Starts with `http://` or `https://`.
    pub address: Arc<str>,
    /// The rows and columns in view that belong to it.
    pub cells: Vec<(u16, Range<u16>)>,
}

/// Only web addresses are links. Anything else could start a program on this computer.
pub(crate) fn is_web_address(address: &str) -> bool {
    let starts_with = |scheme: &str| {
        let start = address.get(..scheme.len());
        start.is_some_and(|start| start.eq_ignore_ascii_case(scheme))
            && address.len() > scheme.len()
    };
    (starts_with("http://") || starts_with("https://"))
        && address.len() <= MAX_ADDRESS
        && !address.contains(|c: char| c.is_control() || c.is_whitespace())
}

/// Finds the marks for each screen, and remembers the lines that stay in view.
#[derive(Default)]
pub(crate) struct Marker {
    highlights: Highlights,
    lines: HashMap<String, Arc<InLine>>,
    unfinished: bool,
}

/// What is in the text of one line, as bytes.
struct InLine {
    /// With the highlight's index.
    highlights: Vec<(Range<usize>, usize)>,
    links: Vec<(Range<usize>, Arc<str>)>,
}

#[derive(Default)]
pub(crate) struct Marks {
    /// The highlighted columns of each row, from left to right. No rows at all if there are none.
    pub(crate) rows: Vec<Vec<(Range<u16>, usize)>>,
    pub(crate) links: Vec<WebLink>,
}

impl Marker {
    pub(crate) fn set_highlights(&mut self, highlights: Highlights) {
        self.highlights = highlights;
        self.lines.clear();
    }

    pub(crate) fn highlight(&self, index: usize) -> Option<&Highlight> {
        self.highlights.0.as_ref()?.highlights.get(index)
    }

    /// The last screen has lines that there was no time for.
    pub(crate) fn is_unfinished(&self) -> bool {
        self.unfinished
    }

    pub(crate) fn marks_in_view<T>(&mut self, term: &Term<T>) -> Marks {
        let started = Instant::now();
        let grid = term.grid();
        let mut before = std::mem::take(&mut self.lines);
        self.unfinished = false;
        let mut marks = Marks::default();
        let mut line = top_of_view(term);
        let end = line + grid.screen_lines();
        while line < end {
            let rows = whole_line(line, grid);
            let first = std::mem::replace(&mut line, rows.end);
            let text = text_of_line(rows.clone(), grid);
            if text.is_empty() {
                continue;
            }
            let found = match self.lines.get(&text) {
                Some(found) => found.clone(),
                None => {
                    let (text, found) = match before.remove_entry(&text) {
                        Some(known) => known,
                        // At least one new line each time, so that it always gets done.
                        None if self.unfinished => continue,
                        None => {
                            let found = Arc::new(self.look_at(&text));
                            self.unfinished = started.elapsed() >= TIME_FOR_ONE_SCREEN;
                            (text, found)
                        }
                    };
                    self.lines.insert(text, found.clone());
                    found
                }
            };
            if !found.highlights.is_empty() {
                marks.rows.resize(grid.screen_lines(), vec![]);
                let bytes = found.highlights.iter().map(|(bytes, _)| bytes.clone());
                let places = places(bytes, rows.clone(), grid);
                for (place, (_, index)) in places.into_iter().zip(&found.highlights) {
                    for (row, columns) in rows_in_view(place, first, term) {
                        marks.rows[row].push((columns, *index));
                    }
                }
            }
            if !found.links.is_empty() {
                let bytes = found.links.iter().map(|(bytes, _)| bytes.clone());
                let places = places(bytes, rows, grid);
                for (place, (_, address)) in places.into_iter().zip(&found.links) {
                    let cells = rows_in_view(place, first, term);
                    let cells: Vec<_> = cells.map(|(row, cols)| (row as u16, cols)).collect();
                    if !cells.is_empty() {
                        let address = address.clone();
                        marks.links.push(WebLink { address, cells });
                    }
                }
            }
        }
        marks
    }

    fn look_at(&self, text: &str) -> InLine {
        let highlights = self.highlights.0.iter().flat_map(|prepared| {
            let found = prepared.regex.find_iter(text);
            found.map(|found| (found.range(), found.pattern().as_usize()))
        });
        InLine {
            highlights: highlights.collect(),
            links: links(text).collect(),
        }
    }
}

fn links(text: &str) -> impl Iterator<Item = (Range<usize>, Arc<str>)> {
    // Without quotes, brackets and lines of tables, which can stand right after an address.
    static ADDRESS: LazyLock<Regex> = LazyLock::new(|| {
        let address = r#"(?i)(?-u:\b)(?:https?://|www\.)[^\s\p{C}<>"'`{}|\\^\x{2500}-\x{257F}]+"#;
        Regex::new(address).expect("the pattern is valid")
    });
    ADDRESS.find_iter(text).filter_map(|found| {
        let address = without_punctuation(found.as_str());
        let bytes = found.start()..found.start() + address.len();
        let (full, host): (Arc<str>, _) = match address.split_once("://") {
            Some((_, rest)) => (address.into(), rest),
            None => (format!("https://{address}").into(), address.get(4..)?),
        };
        let has_host = host.starts_with(|c: char| c.is_alphanumeric() || c == '[');
        (has_host && is_web_address(&full)).then_some((bytes, full))
    })
}

/// Leaves out what belongs to the sentence around an address. A closing bracket stays if it was
/// opened inside.
fn without_punctuation(mut address: &str) -> &str {
    loop {
        let unopened = |open: char, close: char| {
            address.ends_with(close)
                && address.matches(close).count() > address.matches(open).count()
        };
        let ends = address.ends_with(['.', ',', ';', ':', '!', '?', '*'])
            || unopened('(', ')')
            || unopened('[', ']');
        if !ends {
            return address;
        }
        // All of these are one byte.
        address = &address[..address.len() - 1];
    }
}
