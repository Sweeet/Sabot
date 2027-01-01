//! Finds the reply to a TL1 command by its tag, between alarms and other replies.

/// How the device says a command went.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Tl1Code {
    /// `COMPLD`
    Completed,
    /// `PRTL`
    Partial,
    /// `DENY`
    Denied,
    /// `DELAY`
    Delayed,
    /// `RTRV`
    Retrieved,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Tl1Reply {
    /// The last part's, if the reply came in several.
    pub code: Tl1Code,
    /// The text of all parts, without their headers and without alarms that came in between.
    pub lines: Vec<String>,
}

#[derive(Debug)]
pub(crate) struct FoundReply {
    /// The number of the line it starts in.
    pub(crate) line: usize,
    pub(crate) reply: Tl1Reply,
}

/// Goes through the output line by line.
pub(crate) struct Tl1Search {
    tag: String,
    place: Place,
    /// The reply so far.
    found: Option<FoundReply>,
}

#[derive(Clone, Copy, PartialEq)]
enum Place {
    /// Before the reply, or between two of its parts.
    Outside,
    Reply,
    /// An alarm that interrupts the reply.
    Alarm,
}

impl Tl1Search {
    pub(crate) fn new(tag: &str) -> Self {
        Self {
            tag: tag.trim().into(),
            place: Place::Outside,
            found: None,
        }
    }

    /// Takes the next line. Returns the reply if it ends here.
    pub(crate) fn add(&mut self, line: &str, number: usize) -> Option<FoundReply> {
        let more = line.trim() == ">";
        match self.place {
            Place::Outside => {
                if let Some(code) = self.code(line) {
                    self.place = Place::Reply;
                    let new = || FoundReply {
                        line: number,
                        reply: Tl1Reply {
                            code,
                            lines: vec![],
                        },
                    };
                    self.found.get_or_insert_with(new).reply.code = code;
                }
            }
            Place::Reply if ends(line) => return self.found.take(),
            Place::Reply if more => self.place = Place::Outside,
            Place::Reply => {
                let lines = &mut self.found.as_mut()?.reply.lines;
                if is_alarm(line) {
                    self.place = Place::Alarm;
                    // Its header came first.
                    if lines.last().is_some_and(|line| is_header(line)) {
                        lines.pop();
                        while lines.pop_if(|line| line.is_empty()).is_some() {}
                    }
                } else {
                    lines.push(line.into());
                }
            }
            Place::Alarm if ends(line) || more => self.place = Place::Reply,
            Place::Alarm => {}
        }
        None
    }

    /// Returns the reply if it ends in this line, which isn't finished yet.
    pub(crate) fn ends_with(&mut self, line: &str) -> Option<FoundReply> {
        match self.place == Place::Reply && ends(line) {
            true => self.found.take(),
            false => None,
        }
    }

    /// The code, if the reply or its next part starts here.
    fn code(&self, line: &str) -> Option<Tl1Code> {
        let mut words = line.split_whitespace();
        if words.next() != Some("M") || !words.next()?.eq_ignore_ascii_case(&self.tag) {
            return None;
        }
        Some(match words.next()? {
            "COMPLD" => Tl1Code::Completed,
            "PRTL" => Tl1Code::Partial,
            "DENY" => Tl1Code::Denied,
            "DELAY" => Tl1Code::Delayed,
            "RTRV" => Tl1Code::Retrieved,
            _ => return None,
        })
    }
}

/// Text that has a semicolon in it is indented and in quotes.
fn ends(line: &str) -> bool {
    line.trim_start().starts_with(';')
}

/// Such as `*C 123 REPT ALM T1`. The text of a reply is indented.
fn is_alarm(line: &str) -> bool {
    let mut words = line.split_whitespace();
    let level = words.next().unwrap_or_default();
    line.starts_with(level)
        && matches!(level, "*C" | "**" | "*" | "A")
        && (words.next()).is_some_and(|tag| tag.starts_with(|char: char| char.is_ascii_digit()))
        && words.next().is_some()
}

/// Such as `   NODE 26-01-01 00:00:00`.
fn is_header(line: &str) -> bool {
    let mut words = line.split_whitespace().rev();
    let mut has = |count, char| {
        let word = words.next().unwrap_or_default();
        word.matches(char).count() == count
    };
    line.starts_with("   ") && has(2, ':') && has(2, '-')
}
