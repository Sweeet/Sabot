//! Finds passwords in what is typed and printed.

use vt::MASK;

use crate::Secret;

/// TL1 commands that carry a password: logging in, such as `ACT-USER:TID:USER:CTAG::PASSWORD;`,
/// adding and changing users, and changing one's own password. Vendors have more, which are added
/// as we meet them.
const COMMANDS: [&str; 4] = ["ACT-USER", "ENT-USER-SECU", "ED-USER-SECU", "ED-PID"];

/// The password comes after this many colons. The part before it is nearly always empty, and
/// leaving out its colon is an easy mistake that puts the password there. A password with a colon
/// in it goes on after another one if its quotes were forgotten. And vendors put other values, such
/// as a new user name, before or after the password. So everything from here is hidden.
const COLONS: usize = 4;

/// How many more lines a command that isn't finished can go on for.
const MORE_LINES: usize = 3;

/// The words that a prompt for a secret has in it.
const SECRETS: [&str; 4] = ["password", "passphrase", "passcode", "secret"];

/// Whether what is typed after this text is a password.
pub(crate) fn asks_for_secret(line: &str) -> bool {
    let line = line.trim_end();
    line.ends_with(':') && has_secret_word(line)
}

fn has_secret_word(line: &str) -> bool {
    let line = line.to_lowercase();
    SECRETS.iter().any(|word| line.contains(word))
}

/// Hides what follows a prompt for a secret, for lines that were printed earlier. A log sees the
/// device wait at the prompt. This can't, so it also hides what only looks like an answer.
pub(crate) fn hide_answer(line: &mut String) {
    // Quickly rules out most lines.
    if !line.contains(':') || !has_secret_word(line) {
        return;
    }
    let ends = line.match_indices(':').map(|(at, _)| at + 1);
    let Some(end) = ends.into_iter().find(|end| asks_for_secret(&line[..*end])) else {
        return;
    };
    let answer = line[end..].trim_start();
    if !answer.is_empty() {
        line.truncate(line.len() - answer.len());
        line.push_str(MASK);
    }
}

/// How far we are in a command that carries a password.
#[derive(Clone, Copy, Default)]
struct Position {
    colons: usize,
    quoted: bool,
    escaped: bool,
}

#[derive(PartialEq)]
enum Part {
    Plain,
    Secret,
    End,
}

impl Position {
    fn next(&mut self, char: char) -> Part {
        if self.quoted {
            // Colons and semicolons in quotes belong to the password.
            let escaped = self.escaped;
            self.escaped = char == '\\' && !escaped;
            self.quoted = char != '"' || escaped;
        } else {
            match char {
                ';' => return Part::End,
                ':' => {
                    self.colons += 1;
                    return Part::Plain;
                }
                '"' => self.quoted = true,
                _ => {}
            }
        }
        match self.colons < COLONS || char.is_whitespace() && !self.quoted {
            true => Part::Plain,
            false => Part::Secret,
        }
    }
}

/// Whether a command starts here. Returns the length of its name.
fn command(text: &str) -> Option<usize> {
    let name = |command: &str| {
        let start = text.get(..command.len())?;
        // Some devices have variants with more words, such as `ACT-USER-LOCAL`.
        let more = &text[start.len()..];
        let variant = |char: char| char.is_ascii_alphanumeric() || char == '-';
        let length = start.len() + more.find(|char| !variant(char)).unwrap_or(more.len());
        let colon = text[length..].trim_start().starts_with(':');
        (start.eq_ignore_ascii_case(command) && colon).then_some(length)
    };
    COMMANDS.into_iter().find_map(name)
}

/// Quickly rules out most lines.
fn may_have_command(line: &str) -> bool {
    COMMANDS.iter().any(|command| {
        let command = command.as_bytes();
        let same = |part: &[u8]| {
            part[0].eq_ignore_ascii_case(&command[0]) && part.eq_ignore_ascii_case(command)
        };
        line.as_bytes().windows(command.len()).any(same)
    })
}

/// Follows the TL1 command being typed, for text that we show ourselves.
#[derive(Default)]
pub(crate) struct TypedCommand(String);

impl TypedCommand {
    /// Adds a character, and says whether it is part of a password.
    pub(crate) fn add(&mut self, char: char) -> bool {
        self.0.push(char);
        let typed = self.0.trim_start();
        let Some(name) = command(typed) else {
            if matches!(char, ';' | '\r') {
                self.0.clear();
            }
            return false;
        };
        let mut position = Position::default();
        let part = typed[name..].chars().map(|char| position.next(char)).last();
        if part == Some(Part::End) {
            self.0.clear();
        }
        part == Some(Part::Secret)
    }

    pub(crate) fn backspace(&mut self) {
        self.0.pop();
    }
}

/// Hides passwords, line by line: the ones in TL1 commands, and the ones that we sent.
#[derive(Default)]
pub(crate) struct Masker {
    /// A command that goes on in the next line, and for how many lines it still can.
    open: Option<(Position, usize)>,
    message: Message,
    /// The longest first, because one can be a part of another.
    sent: Vec<Secret>,
}

/// Devices report alarms at any time, also in the middle of a command. Such a message comes after
/// an empty line, starts with an indented header and ends with a semicolon on its own line.
#[derive(Default, PartialEq)]
enum Message {
    #[default]
    None,
    MayStart,
    Running,
}

impl Masker {
    pub(crate) fn new(sent: Vec<Secret>) -> Self {
        let mut masker = Self::default();
        sent.into_iter().for_each(|secret| masker.hide(secret));
        masker
    }

    /// Hides this wherever it appears. Nobody can tell where a device repeats it.
    pub(crate) fn hide(&mut self, secret: Secret) {
        if !secret.text().is_empty() {
            self.sent.push(secret);
            (self.sent).sort_by_key(|secret| std::cmp::Reverse(secret.text().len()));
        }
    }

    pub(crate) fn mask(&mut self, mut line: String) -> String {
        for secret in &self.sent {
            if line.contains(secret.text()) {
                line = line.replace(secret.text(), MASK);
            }
        }
        self.mask_commands(line)
    }

    fn mask_commands(&mut self, line: String) -> String {
        if self.open.is_some() {
            let trimmed = line.trim();
            match self.message {
                Message::Running => {
                    if matches!(trimmed, ";" | ">") {
                        self.message = Message::None;
                    }
                    return line;
                }
                _ if trimmed.is_empty() => {
                    self.message = Message::MayStart;
                    return line;
                }
                Message::MayStart if line.starts_with("   ") => {
                    self.message = Message::Running;
                    return line;
                }
                _ => self.message = Message::None,
            }
        }

        if self.open.is_none() && !may_have_command(&line) {
            return line;
        }
        let mut masked = String::with_capacity(line.len());
        let mut rest = &*line;
        let mut open = self.open.take();
        let mut hiding = false;
        // Not in the middle of another word.
        let mut can_start = true;
        while let Some(char) = rest.chars().next() {
            if let Some((position, _)) = &mut open {
                let part = position.next(char);
                if part == Part::Secret {
                    if !std::mem::replace(&mut hiding, true) {
                        masked.push_str(MASK);
                    }
                    rest = &rest[char.len_utf8()..];
                    continue;
                }
                hiding = false;
                if part == Part::End {
                    open = None;
                }
            } else if can_start && let Some(length) = command(rest) {
                masked.push_str(&rest[..length]);
                rest = &rest[length..];
                open = Some((Position::default(), MORE_LINES + 1));
                continue;
            }
            can_start = !char.is_alphanumeric() && char != '-';
            masked.push(char);
            rest = &rest[char.len_utf8()..];
        }
        self.open = open.and_then(|(position, lines)| {
            let lines = lines - 1;
            (lines > 0).then_some((position, lines))
        });
        masked
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mask(lines: &[&str]) -> Vec<String> {
        let mut masker = Masker::default();
        let lines = lines.iter().map(|line| masker.mask((*line).into()));
        lines.collect()
    }

    #[test]
    fn only_the_password_is_hidden() {
        for (line, expected) in [
            ("ACT-USER::TEST:1::SECRET;", "ACT-USER::TEST:1::****;"),
            (
                "< act-user:NODE:TEST:1::SECRET",
                "< act-user:NODE:TEST:1::****",
            ),
            (
                r#"ACT-USER::T:1::"a:b;c\"d";RTRV-HDR:::2;"#,
                "ACT-USER::T:1::****;RTRV-HDR:::2;",
            ),
            (
                "ACT-USER::T:1::S;ACT-USER::U:2::V;",
                "ACT-USER::T:1::****;ACT-USER::U:2::****;",
            ),
            // Mistakes: a colon left out, and quotes forgotten or not closed.
            ("ACT-USER::TEST:1:SECRET;", "ACT-USER::TEST:1:****;"),
            ("ACT-USER::T:1::SEC:RET;", "ACT-USER::T:1::****:****;"),
            (r#"ACT-USER::T:1::"SEC;RET"#, "ACT-USER::T:1::****"),
            ("ACT-USER-LOCAL::T:1::漢;", "ACT-USER-LOCAL::T:1::****;"),
            // Other commands. Not every vendor has the password in the same place.
            (
                "ENT-USER-SECU:NODE:NEW:2::SECRET,,MAINT;",
                "ENT-USER-SECU:NODE:NEW:2::****;",
            ),
            (
                "ED-USER-SECU::TEST:3::NEW,SECRET,,PRIV:;",
                "ED-USER-SECU::TEST:3::****:;",
            ),
            (
                "ED-USER-SECU::TEST:::,SECRET,,1;",
                "ED-USER-SECU::TEST:::****;",
            ),
            ("ed-pid::TEST:4::OLD,NEW;", "ed-pid::TEST:4::****;"),
            // Nothing to hide.
            ("DLT-USER-SECU::TEST:5;", "DLT-USER-SECU::TEST:5;"),
            ("ACT-USER::TEST:1::;", "ACT-USER::TEST:1::;"),
            ("CANC-USER::TEST:3;", "CANC-USER::TEST:3;"),
            ("REACT-USER:a:b:c:d:e", "REACT-USER:a:b:c:d:e"),
            ("the ACT-USER command", "the ACT-USER command"),
        ] {
            assert_eq!(mask(&[line]), [expected]);
        }
    }

    #[test]
    fn what_was_sent_is_hidden_everywhere() {
        let sent = ["pass", "pass;word:1", ""].map(Secret::from);
        let mut masker = Masker::new(sent.into());
        let mut mask = |line: &str| masker.mask(line.into());
        assert_eq!(mask("login=pass;word:1, or pass?"), "login=****, or ****?");
        assert_eq!(mask("ACT-USER::T:1::pass;word:1;"), "ACT-USER::T:1::****;");
        assert_eq!(mask("nothing"), "nothing");
        masker.hide("nothing".into());
        assert_eq!(masker.mask("nothing".into()), MASK);
    }

    #[test]
    fn a_command_can_go_on_in_the_next_line() {
        let lines = mask(&["ACT-USER::TEST:1::", "SECRET", ";", "RTRV-HDR:::2;"]);
        assert_eq!(lines, ["ACT-USER::TEST:1::", "****", ";", "RTRV-HDR:::2;"]);
        // An alarm in the middle stays readable.
        let alarm = [
            "",
            "   NODE1 26-01-01 00:00:00",
            "A  5 REPT ALM",
            "   \"a:b:c:d:e\"",
            ";",
        ];
        let mut lines = vec!["ACT-USER::TEST:1::SEC"];
        lines.extend(alarm);
        lines.push("RET;");
        let masked = mask(&lines);
        assert_eq!(masked[0], "ACT-USER::TEST:1::****");
        assert_eq!(masked[1..6], alarm);
        assert_eq!(masked[6], "****;");
        // One that was given up doesn't hide everything after it.
        let mut lines = vec!["ACT-USER::TEST:1::"];
        lines.extend(["text"; 5]);
        assert_eq!(mask(&lines)[4..], ["text", "text"]);
    }

    #[test]
    fn knows_which_typed_characters_are_secret() {
        let mut typed = TypedCommand::default();
        let mut secret = |text: &str| -> String {
            let mut secret = String::new();
            for char in text.chars() {
                match char {
                    '\x7f' => typed.backspace(),
                    char if typed.add(char) => secret.push(char),
                    _ => {}
                }
            }
            secret
        };
        assert_eq!(secret(r#"ACT-USEX"#), "");
        assert_eq!(secret("\x7fR::TEST:1::a:b;"), "ab");
        assert_eq!(
            secret(r#"RTRV:a:b:c:d:e;act-user::T:1::"x;y";z"#),
            r#""x;y""#
        );
        assert_eq!(secret("\rls\rACT-USER::T:1::\rpw\r;pw"), "pw");
    }

    #[test]
    fn hides_answers_in_earlier_lines() {
        for (line, expected) in [
            ("Password: a:b c", "Password: ****"),
            (
                "joe@192.0.2.1's password:x",
                "joe@192.0.2.1's password:****",
            ),
            (
                "12:00 [sudo] password for joe: x",
                "12:00 [sudo] password for joe: ****",
            ),
            ("Password: ", "Password: "),
            ("login: password", "login: password"),
            ("the password is gone", "the password is gone"),
            ("Ärger: 1", "Ärger: 1"),
        ] {
            let mut hidden = line.to_owned();
            hide_answer(&mut hidden);
            assert_eq!(hidden, expected);
        }
    }

    #[test]
    fn knows_a_prompt_for_a_secret() {
        for line in [
            "Password: ",
            "joe@192.0.2.1's password:",
            "[sudo] password for joe: ",
            "Enter passphrase for key 'k': ",
        ] {
            assert!(asks_for_secret(line), "{line}");
        }
        for line in ["login: ", "Password", "password: abc", ""] {
            assert!(!asks_for_secret(line), "{line}");
        }
    }
}
