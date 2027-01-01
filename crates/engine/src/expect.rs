//! Waiting for something in a session's output: text, a prompt or a TL1 reply.
//!
//! What was waited for never depends on how the output was cut into pieces on its way here. So
//! whatever more output could still change is only decided at the end of a line, or once the device
//! has been quiet.

use std::collections::{HashSet, VecDeque};
use std::fmt;
use std::io;
use std::sync::OnceLock;
use std::time::Duration;

use regex::Regex;
use tokio::runtime::{Builder, Handle, Runtime};
use tokio::sync::{mpsc, oneshot};
use tokio::time::{Instant, sleep_until};

use crate::tl1::{Tl1Reply, Tl1Search};
use crate::{InvalidPattern, OUTPUT_QUEUE, Pattern, PlainText, Size};

/// How long a line without a line break has to stay as it is to count as complete.
const QUIET: Duration = Duration::from_millis(200);

/// How much text can wait to be looked at, or be passed over while waiting. Older text is dropped.
const MOST_TEXT: usize = 16 * 1024 * 1024;

/// What a line costs besides its text, so that empty ones count too.
const LINE_COST: usize = size_of::<String>();

/// What to wait for.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Expected {
    /// Text within one line. Plain text matches as soon as it is there, without regard to spaces at
    /// its end. A regex needs the whole line, so it matches once that has ended or paused.
    Text(Pattern),
    /// Any line without a line break that ends in `>`, `#`, `$` or `%` and stays quiet for a
    /// moment. One that was seen before is recognized without the delay.
    Prompt,
    /// Exactly this prompt, as soon as it is there. Spaces at its end don't matter.
    KnownPrompt(String),
    /// The whole reply to the TL1 command with this tag.
    Tl1Reply { tag: String },
    /// Nothing was printed for this long, counted from when waiting started.
    Quiet(Duration),
}

/// What was found.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Matched {
    /// Which one of the things waited for.
    pub index: usize,
    /// Everything since the last match or the start, with `\n` between lines.
    pub before: String,
    /// The start of `before`, or of a very long reply, is missing because there was too much.
    pub cut: bool,
    pub text: String,
    /// What the groups of a regex matched, starting with the first group.
    pub captures: Vec<Option<String>>,
    /// Only for [`Expected::Tl1Reply`].
    pub reply: Option<Tl1Reply>,
}

/// Why waiting ended without a match.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum NoMatch {
    /// The output so far is kept, and waiting again looks at all of it.
    TimedOut,
    /// The connection is closed, so nothing more can come.
    Closed,
    /// The pattern with this index can't be used.
    Invalid(usize, InvalidPattern),
}

impl fmt::Display for NoMatch {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::TimedOut => f.write_str("it did not come in time"),
            Self::Closed => f.write_str("the session is closed"),
            Self::Invalid(_, error) => write!(f, "the pattern can't be used: {error}"),
        }
    }
}

impl std::error::Error for NoMatch {}

/// Reads a session's output and waits for things in it. See [`crate::Session::expect`].
///
/// It only sees what the device prints, not what local echo adds. The text can hold passwords if
/// the device shows them. It keeps reading between waits, so holding on to it delays nothing.
pub struct Expect {
    requests: mpsc::UnboundedSender<Request>,
}

struct Request {
    search: Search,
    asked_at: Instant,
    /// `None` for no limit.
    until: Option<Instant>,
    answer: oneshot::Sender<Result<Matched, NoMatch>>,
}

/// What a reader gets to hear, in order.
pub(crate) enum Heard {
    Output(std::sync::Arc<[u8]>),
    /// The new size, and the cursor's row in it.
    Resize(Size, u16),
}

/// The session's end of an [`Expect`]. Without a connection, drop it.
pub(crate) struct Listener {
    pub(crate) output: mpsc::Sender<Heard>,
    /// Takes the state of the terminal when listening starts.
    pub(crate) text: oneshot::Sender<PlainText>,
}

impl Expect {
    pub(crate) fn new(runtime: &Handle) -> (Self, Listener) {
        let (requests, waiting) = mpsc::unbounded_channel();
        let (output, heard) = mpsc::channel(OUTPUT_QUEUE);
        let (text, start) = oneshot::channel();
        runtime.spawn(read(start, heard, waiting));
        (Self { requests }, Listener { output, text })
    }

    /// Waits until one of these is in the output that no earlier match has used up. If there are
    /// several, the one that is complete first counts, and then the first in the list.
    ///
    /// Runs on any executor, and can be dropped to stop waiting.
    pub async fn wait(
        &mut self,
        expected: &[Expected],
        at_most: Duration,
    ) -> Result<Matched, NoMatch> {
        let search = Search::new(expected)?;
        let (answer, matched) = oneshot::channel();
        let asked_at = Instant::now();
        let until = asked_at.checked_add(at_most);
        let request = Request {
            search,
            asked_at,
            until,
            answer,
        };
        let _ = self.requests.send(request);
        matched.await.unwrap_or(Err(NoMatch::Closed))
    }
}

/// The thread that does all the looking, so that neither the sessions nor the window wait for it.
/// Starts on first use.
pub(crate) fn runtime() -> io::Result<Handle> {
    static RUNTIME: OnceLock<Runtime> = OnceLock::new();
    if let Some(runtime) = RUNTIME.get() {
        return Ok(runtime.handle().clone());
    }
    let new = Builder::new_multi_thread()
        .worker_threads(1)
        .thread_name("expect")
        .enable_time()
        .build()?;
    if let Err(extra) = RUNTIME.set(new) {
        // Two sessions got here at once. Dropping it would panic in async code.
        extra.shutdown_background();
    }
    runtime()
}

/// Runs until the [`Expect`] is dropped.
async fn read(
    start: oneshot::Receiver<PlainText>,
    mut output: mpsc::Receiver<Heard>,
    mut requests: mpsc::UnboundedReceiver<Request>,
) {
    let Ok(text) = start.await else {
        while let Some(request) = requests.recv().await {
            let _ = request.answer.send(Err(NoMatch::Closed));
        }
        return;
    };
    let mut unread = Unread::new(text);
    let mut waiting: Option<Request> = None;
    let mut open = true;
    let mut heard_at = Instant::now();
    // Whether the current line was looked at since it became quiet.
    let mut looked = false;
    let mut pieces = Vec::with_capacity(OUTPUT_QUEUE);
    loop {
        let until = waiting.as_ref().and_then(|request| request.until);
        let pause = waiting.as_ref().and_then(|request| {
            let (_, pause) = request.search.pause?;
            heard_at.max(request.asked_at).checked_add(pause)
        });
        tokio::select! {
            biased;
            request = requests.recv() => match request {
                Some(request) => {
                    waiting = Some(request);
                    looked = false;
                }
                None => return,
            },
            () = no_longer_wanted(&mut waiting) => waiting = None,
            count = output.recv_many(&mut pieces, OUTPUT_QUEUE), if open => {
                open = count > 0;
                for piece in pieces.drain(..) {
                    match piece {
                        Heard::Output(bytes) => {
                            unread.text.feed(&bytes);
                            heard_at = Instant::now();
                            looked = false;
                        }
                        Heard::Resize(size, row) => unread.text.resize(size, row),
                    }
                }
                if !open {
                    unread.text.end();
                }
                unread.take_lines();
            }
            () = sleep_until(heard_at + QUIET), if waiting.is_some() && open && !looked => {}
            () = sleep_until(pause.unwrap_or(heard_at)), if pause.is_some() && open => {}
            () = sleep_until(until.unwrap_or(heard_at)), if until.is_some() => {}
        }
        if let Some(mut request) = waiting.take() {
            let now = Instant::now();
            let quiet = open && output.is_empty() && now >= heard_at + QUIET;
            looked |= quiet;
            let paused = open && output.is_empty() && pause.is_some_and(|pause| now >= pause);
            let found = (request.search.look(&unread, quiet))
                .or_else(|| request.search.pause_ended(&unread, paused));
            if let Some(hit) = found {
                let _ = request.answer.send(Ok(unread.take(hit)));
            } else if !open {
                let _ = request.answer.send(Err(NoMatch::Closed));
            } else if request.until.is_some_and(|until| now >= until) {
                let _ = request.answer.send(Err(NoMatch::TimedOut));
            } else {
                waiting = Some(request);
            }
        }
        unread.limit(MOST_TEXT);
    }
}

async fn no_longer_wanted(waiting: &mut Option<Request>) {
    match waiting {
        Some(request) => request.answer.closed().await,
        None => std::future::pending().await,
    }
}

/// A place in the text. Lines count from where reading started.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
struct Position {
    line: usize,
    /// In bytes.
    column: usize,
}

/// The text after the last match.
struct Unread {
    /// Has the line that isn't finished yet.
    text: PlainText,
    lines: VecDeque<String>,
    /// How many lines came before these.
    removed: usize,
    /// Where the unread part of the first line starts.
    column: usize,
    bytes: usize,
    /// Some of it was dropped.
    cut: bool,
    /// Prompts seen so far.
    prompts: HashSet<String>,
}

impl Unread {
    fn new(text: PlainText) -> Self {
        let before = text.before_cursor();
        // A line with only spaces can vanish without being finished, and the next one starts at 0.
        let column = match before.trim().is_empty() {
            true => 0,
            false => before.len(),
        };
        Self {
            text,
            lines: VecDeque::new(),
            removed: 0,
            column,
            bytes: 0,
            cut: false,
            prompts: HashSet::new(),
        }
    }

    fn take_lines(&mut self) {
        for line in self.text.take_lines() {
            self.bytes += line.len() + LINE_COST;
            self.lines.push_back(line);
        }
    }

    /// The number of the line that isn't finished.
    fn last(&self) -> usize {
        self.removed + self.lines.len()
    }

    /// Where the unread part of this line starts.
    fn column(&self, line: usize) -> usize {
        match line == self.removed {
            true => self.column,
            false => 0,
        }
    }

    fn remove_line(&mut self) {
        if let Some(line) = self.lines.pop_front() {
            self.bytes -= line.len() + LINE_COST;
            self.removed += 1;
            self.column = 0;
        }
    }

    fn limit(&mut self, most: usize) {
        while self.bytes > most {
            self.remove_line();
            self.cut = true;
        }
    }

    fn between(&self, start: Position, end: Position, last: &str) -> String {
        let mut text = String::new();
        for number in start.line.max(self.removed)..=end.line {
            let line = match number.checked_sub(self.removed) {
                Some(index) if index < self.lines.len() => &self.lines[index],
                _ => last,
            };
            let from = match number == start.line {
                true => start.column,
                false => 0,
            };
            let to = match number == end.line {
                true => end.column.min(line.len()),
                false => line.len(),
            };
            text.push_str(line.get(from..to).unwrap_or_default());
            if number != end.line {
                text.push('\n');
            }
        }
        text
    }

    /// Everything up to the end of the match is read now.
    fn take(&mut self, hit: Hit) -> Matched {
        let last = self.text.before_cursor();
        let first = Position {
            line: self.removed,
            column: self.column,
        };
        let matched = Matched {
            index: hit.index,
            before: self.between(first, hit.start.max(first), &last),
            cut: self.cut,
            text: self.between(hit.start, hit.end, &last),
            captures: hit.captures,
            reply: hit.reply,
        };
        if hit.is_new_prompt {
            self.prompts.insert(matched.text.clone());
        }
        while self.removed < hit.end.line {
            self.remove_line();
        }
        self.column = hit.end.column;
        self.cut = false;
        matched
    }
}

struct Hit {
    index: usize,
    start: Position,
    end: Position,
    captures: Vec<Option<String>>,
    reply: Option<Tl1Reply>,
    is_new_prompt: bool,
}

/// One of the things waited for, ready to use.
enum Wanted {
    Text(Regex),
    Regex(Regex),
    Prompt,
    KnownPrompt(String),
    Tl1Reply(Tl1Search),
    /// See [`Search::pause`].
    Quiet,
}

struct Search {
    wanted: Vec<Wanted>,
    /// The index and the length of the shortest [`Expected::Quiet`].
    pause: Option<(usize, Duration)>,
    /// The next line to look at. The ones before it have nothing.
    next: usize,
}

#[derive(Clone, Copy, PartialEq)]
enum LineState {
    Finished,
    Growing,
    Quiet,
}

impl Search {
    fn new(expected: &[Expected]) -> Result<Self, NoMatch> {
        let wanted = expected.iter().enumerate().map(|(index, expected)| {
            Ok(match expected {
                Expected::Text(pattern) => {
                    let invalid = |error| NoMatch::Invalid(index, error);
                    let regex = line_pattern(pattern).map_err(invalid)?;
                    match pattern.regex {
                        true => Wanted::Regex(regex),
                        false => Wanted::Text(regex),
                    }
                }
                Expected::Prompt => Wanted::Prompt,
                Expected::KnownPrompt(prompt) => Wanted::KnownPrompt(prompt.trim_end().into()),
                Expected::Tl1Reply { tag } => Wanted::Tl1Reply(Tl1Search::new(tag)),
                Expected::Quiet(_) => Wanted::Quiet,
            })
        });
        let pauses = (expected.iter().enumerate()).filter_map(|(index, expected)| match expected {
            Expected::Quiet(pause) => Some((index, *pause)),
            _ => None,
        });
        Ok(Self {
            pause: pauses.min_by_key(|(_, pause)| *pause),
            wanted: wanted.collect::<Result<_, _>>()?,
            next: 0,
        })
    }

    /// Looks at what is new since the last time. `quiet` is about the line that isn't finished.
    fn look(&mut self, unread: &Unread, quiet: bool) -> Option<Hit> {
        self.next = self.next.max(unread.removed);
        while self.next < unread.last() {
            let line = &unread.lines[self.next - unread.removed];
            let hit = self.look_at(line, LineState::Finished, unread);
            if hit.is_some() {
                return hit;
            }
            self.next += 1;
        }
        let state = match quiet {
            true => LineState::Quiet,
            false => LineState::Growing,
        };
        // A regex that could still match would have to be compared with the others.
        let has_regex = || self.wanted.iter().any(|w| matches!(w, Wanted::Regex(_)));
        if state == LineState::Growing && has_regex() {
            return None;
        }
        self.look_at(&unread.text.before_cursor(), state, unread)
    }

    /// Everything so far is read, if the device was quiet for long enough.
    fn pause_ended(&self, unread: &Unread, paused: bool) -> Option<Hit> {
        let (index, _) = self.pause.filter(|_| paused)?;
        let before = unread.text.before_cursor();
        let end = Position {
            line: unread.last(),
            // As in `Unread::new`.
            column: if before.trim().is_empty() {
                0
            } else {
                before.len()
            },
        };
        Some(Hit {
            index,
            start: end,
            end,
            captures: vec![],
            reply: None,
            is_new_prompt: false,
        })
    }

    /// Looks at the line `self.next`.
    fn look_at(&mut self, line: &str, state: LineState, unread: &Unread) -> Option<Hit> {
        let number = self.next;
        let from = unread.column(number);
        let at = |column| Position {
            line: number,
            column,
        };
        let mut first: Option<Hit> = None;
        for (index, wanted) in self.wanted.iter_mut().enumerate() {
            let mut hit = Hit {
                index,
                start: at(from),
                end: at(line.trim_end().len()),
                captures: vec![],
                reply: None,
                is_new_prompt: false,
            };
            match wanted {
                Wanted::Text(regex) | Wanted::Regex(regex) => {
                    let Some(captures) = first_match(regex, line, from) else {
                        continue;
                    };
                    let text = |group: regex::Match| group.as_str().into();
                    let whole = captures.get_match();
                    (hit.start, hit.end) = (at(whole.start()), at(whole.end()));
                    hit.captures = captures.iter().skip(1).map(|g| g.map(text)).collect();
                }
                Wanted::Prompt => {
                    let Some(prompt) = new_prompt(line, from, looks_like_prompt) else {
                        continue;
                    };
                    hit.is_new_prompt = !unread.prompts.contains(prompt);
                    if state == LineState::Finished
                        || state == LineState::Growing && hit.is_new_prompt
                    {
                        continue;
                    }
                }
                Wanted::KnownPrompt(known) => {
                    if state == LineState::Finished
                        || new_prompt(line, from, |line| line == known).is_none()
                    {
                        continue;
                    }
                }
                Wanted::Quiet => continue,
                Wanted::Tl1Reply(search) => {
                    // The rest of a line that was partly read isn't the start of a message.
                    let line = if from == 0 { line } else { "" };
                    let found = match state {
                        LineState::Finished => search.add(line, number),
                        _ => search.ends_with(line),
                    };
                    let Some(found) = found else {
                        continue;
                    };
                    let semicolon = line.len() - line.trim_start().len();
                    (hit.start, hit.end) = (
                        Position {
                            line: found.line,
                            column: 0,
                        },
                        at(semicolon + 1),
                    );
                    hit.reply = Some(found.reply);
                }
            }
            if first.as_ref().is_none_or(|first| hit.end < first.end) {
                first = Some(hit);
            }
        }
        first
    }
}

/// Lines have no spaces at their end once they are finished, so they don't count in plain text.
fn line_pattern(pattern: &Pattern) -> Result<Regex, InvalidPattern> {
    let invalid = |reason: &str| Err(InvalidPattern(reason.into()));
    let text = match pattern.regex {
        true => pattern.text.as_str(),
        false => pattern.text.trim_end_matches(' '),
    };
    if !pattern.regex && text.contains(['\r', '\n']) {
        return invalid("it has a line break, and one line is searched at a time");
    }
    let text = text.into();
    let regex = Pattern { text, ..*pattern }.compile()?;
    match regex.is_match("") {
        true => invalid("it also matches when there is no text"),
        false => Ok(regex),
    }
}

/// Finding nothing between two characters isn't a match.
fn first_match<'a>(regex: &Regex, line: &'a str, from: usize) -> Option<regex::Captures<'a>> {
    let mut from = from;
    while line.is_char_boundary(from) {
        let captures = regex.captures_at(line, from)?;
        let found = captures.get_match();
        if !found.is_empty() {
            return Some(captures);
        }
        from = found.end() + line[found.end()..].chars().next()?.len_utf8();
    }
    None
}

/// The prompt in this line, unless it was there before `from`, where reading goes on.
fn new_prompt(line: &str, from: usize, is_prompt: impl Fn(&str) -> bool) -> Option<&str> {
    let (old, new) = (line.get(..from)?, line.get(from..)?);
    let is_new = !new.trim().is_empty() && !is_prompt(old.trim_end());
    let prompt = line.trim_end();
    (is_new && is_prompt(prompt)).then(|| prompt.get(from..).unwrap_or_default())
}

/// `line` has no spaces at its end.
fn looks_like_prompt(line: &str) -> bool {
    match line.strip_suffix('%') {
        // Progress, such as `Copying: 50%`.
        Some(before) => {
            !before.ends_with(|char: char| char.is_ascii_digit()) || {
                let word = before.split([' ', '(', '[', ':']).next_back();
                word.is_some_and(|word| word.parse::<f64>().is_err())
            }
        }
        None => line.ends_with(['>', '#', '$']),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Tl1Code;

    const SIZE: Size = Size {
        columns: 80,
        rows: 24,
    };

    fn text(text: &str) -> Expected {
        Expected::Text(Pattern {
            text: text.into(),
            match_case: true,
            regex: false,
        })
    }

    fn regex(text: &str) -> Expected {
        Expected::Text(Pattern {
            text: text.into(),
            match_case: true,
            regex: true,
        })
    }

    fn tl1(tag: &str) -> Expected {
        Expected::Tl1Reply { tag: tag.into() }
    }

    fn unread(before: &str) -> Unread {
        let mut terminal = crate::create_terminal(SIZE);
        terminal.feed(before.as_bytes(), &mut vec![]);
        Unread::new(terminal.plain_text())
    }

    /// Waits for each of these in turn, in pieces that come one right after the other.
    fn matches(before: &str, pieces: &[&[u8]], waits: &[&[Expected]]) -> Vec<Matched> {
        let mut unread = unread(before);
        let mut waits = waits.iter().map(|wait| Search::new(wait).unwrap());
        let mut search = waits.next();
        let mut matches = vec![];
        let quiet = [&b""[..]];
        for (i, piece) in pieces.iter().chain(&quiet).enumerate() {
            unread.text.feed(piece);
            unread.take_lines();
            while let Some(hit) = search
                .as_mut()
                .and_then(|search| search.look(&unread, i == pieces.len()))
            {
                matches.push(unread.take(hit));
                search = waits.next();
            }
        }
        matches
    }

    /// Cuts the output at every place, and into single bytes. All have to give the same.
    #[track_caller]
    fn matches_however_cut(before: &str, output: &str, waits: &[&[Expected]]) -> Vec<Matched> {
        let output = output.as_bytes();
        let whole = matches(before, &[output], waits);
        for at in 1..output.len() {
            let (start, end) = output.split_at(at);
            let cut = matches(before, &[start, end], waits);
            assert_eq!(cut, whole, "cut at {at}");
        }
        let bytes: Vec<_> = output.chunks(1).collect();
        assert_eq!(matches(before, &bytes, waits), whole, "single bytes");
        whole
    }

    #[test]
    fn finds_text_without_colors_however_it_is_cut() {
        let output = "\x1b[1;32mlog\x1b[0min: joe\r\nPass\x1b[Kword: \r\n漢字 ok\r\n";
        let waits: [&[_]; 3] = [&[text("login: ")], &[text("Password:")], &[text("字 ok")]];
        let found = matches_however_cut("", output, &waits);
        assert_eq!(found.len(), 3);
        assert_eq!((&*found[0].before, &*found[0].text), ("", "login:"));
        assert_eq!(
            (&*found[1].before, &*found[1].text),
            (" joe\n", "Password:")
        );
        assert_eq!((&*found[2].before, &*found[2].text), ("\n漢", "字 ok"));
    }

    #[test]
    fn long_lines_that_wrap_are_one_line() {
        let output = format!("{}needle{}\r\n", "x".repeat(77), "y".repeat(100));
        let found = matches_however_cut("", &output, &[&[text("needle")]]);
        assert_eq!(found[0].before.len(), 77);
    }

    #[test]
    fn a_regex_gives_what_its_groups_matched() {
        let output = "Version 12.4(3), up 3 days\r\nVersion 15";
        let pattern = [regex(r"Version (\d+)(\.\d+)?")];
        let found = matches_however_cut("", output, &[&pattern, &pattern]);
        assert_eq!(found[0].captures, [Some("12".into()), Some(".4".into())]);
        assert_eq!(found[0].text, "Version 12.4");
        assert_eq!(found[1].before, "(3), up 3 days\n");
        assert_eq!(found[1].captures, [Some("15".into()), None]);
    }

    #[test]
    fn the_one_that_is_complete_first_counts() {
        let first = |expected: &[Expected]| {
            let found = matches_however_cut("", "error 42 found\r\n", &[expected]);
            (found[0].index, found[0].text.clone())
        };
        assert_eq!(first(&[text("found"), text("error")]), (1, "error".into()));
        assert_eq!(first(&[text("error 42"), text("rr")]), (1, "rr".into()));
        assert_eq!(first(&[text("rror"), text("error")]), (0, "rror".into()));
        let number = regex(r"error \d+");
        assert_eq!(first(&[text("found"), number.clone()]).0, 1);
        assert_eq!(first(&[number, text("err")]).0, 1);
    }

    #[test]
    fn finds_a_prompt_but_not_the_old_one() {
        let output = "show ip >\r\nuse # or >\r\n\x1b[1mr1(config)\x1b[0m# ";
        let found = matches_however_cut("r1# ", output, &[&[Expected::Prompt]]);
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].before, "show ip >\nuse # or >\n");
        assert_eq!(found[0].text, "r1(config)#");
        // Nothing but the echo, and a prompt that is drawn again.
        for output in ["show #", "\rr1# ", "\r\n", "\r\nCopying: 50%", "\r\n (7.5%"] {
            let found = matches_however_cut("r1# ", output, &[&[Expected::Prompt]]);
            assert_eq!(found, [], "{output:?}");
        }
        for prompt in ["r1>", "$", "host%", "host1%", "[joe@srv ~]$"] {
            let found = matches_however_cut("", &format!("\r\n{prompt} "), &[&[Expected::Prompt]]);
            assert_eq!(found[0].text, prompt);
        }
    }

    #[test]
    fn a_prompt_seen_before_needs_no_quiet_moment() {
        let mut unread = unread("");
        let mut look = |output: &str, quiet| {
            unread.text.feed(output.as_bytes());
            unread.take_lines();
            let mut search = Search::new(&[Expected::Prompt]).unwrap();
            let hit = search.look(&unread, quiet)?;
            Some(unread.take(hit).text)
        };
        assert_eq!(look("r1#", false), None);
        assert_eq!(look("", true).as_deref(), Some("r1#"));
        assert_eq!(look("show clock\r\n12:00\r\n", true), None);
        assert_eq!(look("r1#", false).as_deref(), Some("r1#"));
        assert_eq!(look("conf t\r\nr1(config)#", false), None);
    }

    #[test]
    fn a_known_prompt_is_matched_exactly() {
        let known = [Expected::KnownPrompt("sw ready: ".into())];
        let output = "ls\r\nnot sw ready:\r\nsw ready: ";
        let found = matches_however_cut("sw ready: ", output, &[&known]);
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].text, "sw ready:");
    }

    const ALARM: &str =
        "\r\n\n   NODE 26-01-01 00:00:01\r\n*C 7 REPT ALM T1\r\n   \"1-1:MJ,LOS\"\r\n;";

    #[test]
    fn finds_a_tl1_reply_by_its_tag() {
        let output = format!(
            "RTRV-ALM:::42;\r\nIP 42\r\n<{ALARM}\
             \r\n\n   NODE 26-01-01 00:00:02\r\nM  41 DENY\r\n   IICT\r\n;\
             \r\n\n   NODE 26-01-01 00:00:02\r\nM  42 COMPLD\r\n   \"1-1:a;b\"\r\n>\
             {ALARM}\
             \r\n\n   NODE 26-01-01 00:00:03\r\nM  42 COMPLD\r\n   \"1-2:c\"\r\n;\r\n<"
        );
        let found = matches_however_cut("< ", &output, &[&[tl1("42")], &[text("<")]]);
        let reply = found[0].reply.as_ref().unwrap();
        assert_eq!(reply.code, Tl1Code::Completed);
        assert_eq!(reply.lines, ["   \"1-1:a;b\"", "   \"1-2:c\""]);
        assert!(found[0].before.starts_with("RTRV-ALM:::42;\nIP 42\n<\n"));
        assert!(found[0].before.contains("M  41 DENY"));
        assert!(found[0].text.starts_with("M  42 COMPLD"));
        assert!(found[0].text.ends_with("\"1-2:c\"\n;"));
        assert_eq!(found[1].before, "\n");
    }

    #[test]
    fn tl1_replies_with_other_codes_or_an_alarm_inside() {
        for (word, code) in [
            ("COMPLD", Tl1Code::Completed),
            ("PRTL", Tl1Code::Partial),
            ("DENY", Tl1Code::Denied),
            ("DELAY", Tl1Code::Delayed),
            ("RTRV", Tl1Code::Retrieved),
        ] {
            let output = format!(
                "\r\n\n   NODE 26-01-01 00:00:02\r\nM  a1 {word}\r\n   one{ALARM}\r\n   two\r\n;"
            );
            let found = matches_however_cut("", &output, &[&[tl1("A1")]]);
            let reply = found[0].reply.as_ref().unwrap();
            assert_eq!(reply.code, code);
            assert_eq!(reply.lines, ["   one", "   two"]);
        }
        // Not complete, and not ours.
        for output in [
            "M  1 COMPLD\r\n   text\r\n>\r\n",
            "M  12 COMPLD\r\n;",
            "IP 1\r\n;",
        ] {
            assert_eq!(matches_however_cut("", output, &[&[tl1("1")]]), []);
        }
    }

    #[test]
    fn too_much_text_is_cut_at_the_start() {
        let mut unread = unread("");
        unread.text.feed(b"one\r\ntwo\r\nthree\r\nr1#");
        unread.take_lines();
        unread.limit(2 * LINE_COST + 8);
        let mut search = Search::new(&[Expected::Prompt]).unwrap();
        let hit = search.look(&unread, true).unwrap();
        let found = unread.take(hit);
        assert_eq!((&*found.before, found.cut), ("two\nthree\n", true));
        unread.limit(0);
        assert!(!unread.cut);
    }

    #[test]
    fn refuses_patterns_that_cannot_work() {
        for (index, pattern) in [text("a\nb"), text("  "), regex("("), regex("a*")]
            .into_iter()
            .enumerate()
        {
            let mut all = vec![Expected::Prompt; index];
            all.push(pattern);
            let error = Search::new(&all).err();
            assert!(matches!(error, Some(NoMatch::Invalid(at, _)) if at == index));
        }
    }
}
