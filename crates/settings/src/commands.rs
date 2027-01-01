//! The command library: saved commands, and the sets of buttons that hold them.

use std::collections::HashSet;
use std::fmt;
use std::path::{Path, PathBuf};
use std::str::FromStr;
use std::sync::{LazyLock, Mutex};
use std::time::Duration;

use serde::{Deserialize, Deserializer, Serialize, Serializer, de};
use toml_edit::DocumentMut;

use crate::text_file::{Entry, TextFile, mistake, parse, write_entries};
use crate::{Mark, folder};

const NAME: &str = "commands.toml";

/// What counts until the user changes something, and then what the file starts with.
const STARTER: &str = include_str!("commands.toml");

/// Everything in the file, in its order.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Library {
    #[serde(rename = "command")]
    pub commands: Vec<SavedCommand>,
    #[serde(rename = "set")]
    pub sets: Vec<ButtonSet>,
}

/// Something that buttons and keys do.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(try_from = "WrittenCommand", into = "WrittenCommand")]
pub struct SavedCommand {
    pub id: String,
    pub name: String,
    pub does: Does,
    pub color: Mark,
    /// Ask before sending.
    pub confirm: bool,
    pub key: Option<Key>,
    /// The key also works in terminals whose button set doesn't have the command.
    pub key_everywhere: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Does {
    /// As the user wrote it. See [`CommandText`].
    Send { text: String, enter: bool },
    /// The name of an app action, which only the app knows.
    Action(String),
}

/// As it is in the file.
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct WrittenCommand {
    id: String,
    name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    send: Option<String>,
    /// Press Enter at the end, which is usual.
    #[serde(default = "yes", skip_serializing_if = "Clone::clone")]
    enter: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    action: Option<String>,
    #[serde(default, skip_serializing_if = "is_none")]
    color: Mark,
    #[serde(default, skip_serializing_if = "is_off")]
    confirm: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    key: Option<Key>,
    #[serde(default, skip_serializing_if = "is_off")]
    key_everywhere: bool,
}

fn yes() -> bool {
    true
}

fn is_off(on: &bool) -> bool {
    !on
}

fn is_none(color: &Mark) -> bool {
    *color == Mark::None
}

impl From<SavedCommand> for WrittenCommand {
    fn from(command: SavedCommand) -> Self {
        let (send, enter, action) = match command.does {
            Does::Send { text, enter } => (Some(text), enter, None),
            Does::Action(action) => (None, true, Some(action)),
        };
        Self {
            id: command.id,
            name: command.name,
            send,
            enter,
            action,
            color: command.color,
            confirm: command.confirm,
            key: command.key,
            key_everywhere: command.key_everywhere,
        }
    }
}

impl TryFrom<WrittenCommand> for SavedCommand {
    type Error = String;

    fn try_from(written: WrittenCommand) -> Result<Self, String> {
        let name = written.name;
        let does = match (written.send, written.action) {
            (Some(text), None) => {
                CommandText::parse(&text).map_err(|error| format!("in \"{name}\", {error}"))?;
                let enter = written.enter;
                Does::Send { text, enter }
            }
            // The actions that do harm ask by themselves.
            (None, Some(_)) if written.confirm => {
                return Err(format!("\"{name}\" can't have confirm with an action"));
            }
            (None, Some(action)) => Does::Action(action),
            _ => return Err(format!("\"{name}\" needs either send or action")),
        };
        Ok(Self {
            id: written.id,
            name,
            does,
            color: written.color,
            confirm: written.confirm,
            key: written.key,
            key_everywhere: written.key_everywhere,
        })
    }
}

impl SavedCommand {
    /// What it sends, with Enter at the end if it is pressed. `None` for an app action.
    pub fn text(&self) -> Option<CommandText> {
        match &self.does {
            // A mistake is found when the file is read.
            Does::Send { text, enter } => {
                let mut text = CommandText::parse(text).unwrap_or_default();
                if *enter {
                    text.push("\r");
                }
                Some(text)
            }
            Does::Action(_) => None,
        }
    }
}

/// What a command sends, in pieces.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct CommandText(pub Vec<CommandPiece>);

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CommandPiece {
    Text(String),
    Pause(Duration),
    /// The user types it each time. `start` is what is there at first.
    Ask {
        label: String,
        start: String,
    },
    /// A new number each time, for TL1.
    Tag,
}

impl CommandText {
    pub const PAUSE: Duration = Duration::from_secs(1);
    const ASK: &str = "{ask:";
    const TAG: &str = "{tag}";

    /// Reads text with `\r`, `{ask:Port}` and so on in it. The error is the end of a sentence,
    /// without its period.
    pub fn parse(text: &str) -> Result<Self, String> {
        let mut all = Self::default();
        let mut rest = text;
        while let Some(at) = rest.find(['\\', '{']) {
            all.push(&rest[..at]);
            rest = &rest[at..];
            if let Some(after) = rest.strip_prefix(Self::TAG) {
                all.0.push(CommandPiece::Tag);
                rest = after;
            } else if let Some(after) = rest.strip_prefix(Self::ASK) {
                let (asked, after) = (after.split_once('}'))
                    .ok_or("the question that starts with \"{ask:\" needs a \"}\" at its end")?;
                let (label, start) = asked.split_once('=').unwrap_or((asked, ""));
                if label.trim().is_empty() {
                    return Err("\"{ask:}\" needs a name after the colon".into());
                }
                all.0.push(CommandPiece::Ask {
                    label: label.trim().into(),
                    start: start.into(),
                });
                rest = after;
            } else if let Some(after) = rest.strip_prefix('\\') {
                rest = all.escape(after)?;
            } else {
                all.push("{");
                rest = &rest[1..];
            }
        }
        all.push(rest);
        Ok(all)
    }

    /// Takes what comes after a backslash, and returns the rest.
    fn escape<'a>(&mut self, after: &'a str) -> Result<&'a str, String> {
        let mut chars = after.chars();
        match chars.next() {
            Some('r') => self.push("\r"),
            Some('n') => self.push("\n"),
            Some('t') => self.push("\t"),
            Some('e') => self.push("\x1b"),
            Some('\\') => self.push("\\"),
            Some('p') => self.0.push(CommandPiece::Pause(Self::PAUSE)),
            Some('x') => {
                let digits = after.get(1..3);
                let number = digits.and_then(|digits| u8::from_str_radix(digits, 16).ok());
                let number = number.filter(u8::is_ascii).ok_or(
                    "\"\\x\" needs two digits from 00 to 7f after it, such as \"\\x03\" for Ctrl+C",
                )?;
                self.push(char::from(number).encode_utf8(&mut [0; 4]));
                return Ok(&after[3..]);
            }
            _ => {
                return Err(
                    "a backslash needs r, n, t, e, p, x03 or another backslash after it".to_owned(),
                );
            }
        }
        Ok(chars.as_str())
    }

    fn push(&mut self, text: &str) {
        match self.0.last_mut() {
            _ if text.is_empty() => {}
            Some(CommandPiece::Text(last)) => last.push_str(text),
            _ => self.0.push(CommandPiece::Text(text.into())),
        }
    }

    /// What the user is asked for, and what is there at first. Each label is asked for once.
    pub fn asks(&self) -> Vec<(&str, &str)> {
        let mut asks: Vec<(&str, &str)> = vec![];
        for piece in &self.0 {
            if let CommandPiece::Ask { label, start } = piece
                && !asks.iter().any(|(known, _)| known == label)
            {
                asks.push((label, start));
            }
        }
        asks
    }
}

/// A key with what is held, written like `ctrl-shift-f5`.
#[derive(Clone, Debug, Default, PartialEq, Eq, Hash)]
pub struct Key {
    pub ctrl: bool,
    pub alt: bool,
    pub shift: bool,
    pub cmd: bool,
    /// In lower case, such as `a`, `-`, `f5` or `pageup`.
    pub key: String,
}

impl Key {
    /// The error is a sentence.
    pub fn check(&self) -> Result<(), &'static str> {
        if self.key.is_empty() {
            return Err("There is no key after what is held.");
        }
        let types = self.key.chars().nth(1).is_none()
            || ["enter", "tab", "escape", "backspace", "space"].contains(&&*self.key);
        if types && !(self.ctrl || self.alt || self.cmd) {
            return Err("This key is needed for typing. Hold Ctrl or Alt with it.");
        }
        Ok(())
    }
}

impl fmt::Display for Key {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let held = [
            (self.ctrl, "ctrl-"),
            (self.alt, "alt-"),
            (self.shift, "shift-"),
            (self.cmd, "cmd-"),
        ];
        for (_, name) in held.into_iter().filter(|(held, _)| *held) {
            f.write_str(name)?;
        }
        f.write_str(&self.key)
    }
}

impl FromStr for Key {
    type Err = String;

    fn from_str(text: &str) -> Result<Self, String> {
        let text = text.trim().to_lowercase();
        let mut key = Self::default();
        let mut rest = &*text;
        // The key itself can be a minus.
        while let Some((name, after)) = rest.split_once('-').filter(|(_, after)| !after.is_empty())
        {
            let held = match name {
                "ctrl" => &mut key.ctrl,
                "alt" => &mut key.alt,
                "shift" => &mut key.shift,
                "cmd" => &mut key.cmd,
                _ => {
                    return Err(format!(
                        "the key \"{text}\" can only have ctrl, alt, shift and cmd before the last -"
                    ));
                }
            };
            *held = true;
            rest = after;
        }
        key.key = rest.into();
        match key.check() {
            Ok(()) => Ok(key),
            Err(error) => {
                let error = error.trim_end_matches('.');
                Err(format!("the key \"{text}\" can't be used. {error}"))
            }
        }
    }
}

impl Serialize for Key {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.collect_str(self)
    }
}

impl<'de> Deserialize<'de> for Key {
    fn deserialize<D: Deserializer<'de>>(value: D) -> Result<Self, D::Error> {
        (String::deserialize(value)?.parse()).map_err(de::Error::custom)
    }
}

/// A named row of buttons, for one kind of device.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ButtonSet {
    pub id: String,
    pub name: String,
    /// For sessions that don't say which one they use.
    #[serde(default, skip_serializing_if = "is_off")]
    pub default: bool,
    #[serde(default)]
    pub buttons: Vec<SetButton>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(
    untagged,
    expecting = "a button is the id of a command, or a list with a name and commands"
)]
pub enum SetButton {
    /// The ID of a command.
    Command(String),
    List(ButtonList),
}

/// A button that opens a list of commands.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ButtonList {
    pub name: String,
    #[serde(default, skip_serializing_if = "is_none")]
    pub color: Mark,
    /// Their IDs.
    #[serde(default)]
    pub commands: Vec<String>,
}

/// Where a button is in its set.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct ButtonPlace {
    /// The place of the list that it is in.
    pub list: Option<usize>,
    pub index: usize,
}

impl ButtonPlace {
    /// In the set itself.
    pub fn top(index: usize) -> Self {
        Self { list: None, index }
    }
}

impl ButtonSet {
    pub fn has(&self, command: &str) -> bool {
        self.buttons.iter().any(|button| match button {
            SetButton::Command(id) => id == command,
            SetButton::List(list) => list.commands.iter().any(|id| id == command),
        })
    }

    pub fn button(&self, place: ButtonPlace) -> Option<SetButton> {
        match place.list {
            None => self.buttons.get(place.index).cloned(),
            Some(list) => match self.buttons.get(list)? {
                SetButton::List(list) => {
                    (list.commands.get(place.index)).map(|id| SetButton::Command(id.clone()))
                }
                SetButton::Command(_) => None,
            },
        }
    }

    /// Puts a button in front of the one at a place, or at the end. A list can't be in a list.
    pub fn insert(&mut self, button: SetButton, place: ButtonPlace) -> bool {
        let Some(list) = place.list else {
            let index = place.index.min(self.buttons.len());
            self.buttons.insert(index, button);
            return true;
        };
        let (Some(SetButton::List(list)), SetButton::Command(id)) =
            (self.buttons.get_mut(list), button)
        else {
            return false;
        };
        list.commands
            .insert(place.index.min(list.commands.len()), id);
        true
    }

    /// Only takes it off this set. The command stays.
    pub fn remove(&mut self, place: ButtonPlace) -> Option<SetButton> {
        let button = self.button(place)?;
        match place.list {
            None => {
                self.buttons.remove(place.index);
            }
            Some(list) => {
                if let Some(SetButton::List(list)) = self.buttons.get_mut(list) {
                    list.commands.remove(place.index);
                }
            }
        }
        Some(button)
    }

    /// Puts a button in front of the one at another place.
    pub fn move_button(&mut self, from: ButtonPlace, to: ButtonPlace) -> bool {
        let Some(button) = self.button(from) else {
            return false;
        };
        if !self.insert(button, to) {
            return false;
        }
        // The new one may have moved the old one on.
        let moves = |place: usize| place + usize::from(to.list.is_none() && to.index <= place);
        let old = match from.list {
            None => ButtonPlace::top(moves(from.index)),
            Some(list) => ButtonPlace {
                list: Some(moves(list)),
                index: from.index + usize::from(to.list == Some(list) && to.index <= from.index),
            },
        };
        self.remove(old);
        true
    }

    fn forget(&mut self, gone: impl Fn(&str) -> bool) {
        self.buttons
            .retain(|button| !matches!(button, SetButton::Command(id) if gone(id)));
        for button in &mut self.buttons {
            if let SetButton::List(list) = button {
                list.commands.retain(|id| !gone(id));
            }
        }
    }
}

impl Library {
    /// The sets that come with the app.
    pub fn starter() -> &'static Self {
        static LIBRARY: LazyLock<Library> =
            LazyLock::new(|| read(STARTER).expect("the starter sets are valid"));
        &LIBRARY
    }

    pub fn command(&self, id: &str) -> Option<&SavedCommand> {
        self.commands.iter().find(|command| command.id == id)
    }

    pub fn set(&self, id: &str) -> Option<&ButtonSet> {
        self.sets.iter().find(|set| set.id == id)
    }

    /// `None` only if there are no sets.
    pub fn default_set(&self) -> Option<&ButtonSet> {
        let chosen = self.sets.iter().find(|set| set.default);
        chosen.or_else(|| self.sets.first())
    }

    /// Replaces the command with the same ID, or adds a new one.
    pub fn put_command(&mut self, command: SavedCommand) {
        match self.commands.iter_mut().find(|old| old.id == command.id) {
            Some(old) => *old = command,
            None => self.commands.push(command),
        }
    }

    /// Also takes it off every set.
    pub fn remove_command(&mut self, id: &str) {
        self.commands.retain(|command| command.id != id);
        for set in &mut self.sets {
            set.forget(|other| other == id);
        }
    }

    /// Replaces the set with the same ID, or adds a new one.
    pub fn put_set(&mut self, set: ButtonSet) {
        match self.sets.iter_mut().find(|old| old.id == set.id) {
            Some(old) => *old = set,
            None => self.sets.push(set),
        }
    }

    /// The commands stay.
    pub fn remove_set(&mut self, id: &str) {
        self.sets.retain(|set| set.id != id);
    }

    pub fn use_by_default(&mut self, set: &str) {
        for known in &mut self.sets {
            known.default = known.id == set;
        }
    }

    /// Changes one set. Commands that are gone by now don't come back with it.
    pub fn change_set(&mut self, id: &str, change: impl FnOnce(&mut ButtonSet)) {
        let Some(set) = self.sets.iter_mut().find(|set| set.id == id) else {
            return;
        };
        change(set);
        let commands = &self.commands;
        set.forget(|id| !commands.iter().any(|command| command.id == id));
    }

    /// The commands that no button has.
    pub fn without_button(&self) -> impl Iterator<Item = &SavedCommand> {
        let unused = |command: &&SavedCommand| !self.sets.iter().any(|set| set.has(&command.id));
        self.commands.iter().filter(unused)
    }

    /// What a key does in a terminal with this button set.
    pub fn of_key(&self, key: &Key, set: Option<&ButtonSet>) -> Option<&SavedCommand> {
        let mut found = None;
        for command in &self.commands {
            if command.key.as_ref() != Some(key) {
                continue;
            }
            if set.is_some_and(|set| set.has(&command.id)) {
                return Some(command);
            }
            if command.key_everywhere {
                found.get_or_insert(command);
            }
        }
        found
    }

    /// Another command with the same key in the same place. `sets` are the ones that the command
    /// will be in.
    pub fn same_key(&self, command: &SavedCommand, sets: &[&str]) -> Option<&SavedCommand> {
        let key = command.key.as_ref()?;
        self.commands.iter().find(|other| {
            other.id != command.id
                && other.key.as_ref() == Some(key)
                && (other.key_everywhere && command.key_everywhere
                    || (self.sets.iter()).any(|set| sets.contains(&&*set.id) && set.has(&other.id)))
        })
    }

    /// The error is the rest of a sentence, without its period.
    fn check(&self) -> Result<(), String> {
        let commands = self.commands.iter().map(|c| ("command", &c.id, &c.name));
        let sets = self.sets.iter().map(|set| ("set", &set.id, &set.name));
        let mut ids = HashSet::new();
        for (what, id, name) in commands.chain(sets) {
            if name.trim().is_empty() {
                return Err(format!("the {what} with the id \"{id}\" has no name"));
            }
            if id.is_empty() {
                return Err(format!("\"{name}\" has an empty id"));
            }
            if !ids.insert((what, id)) {
                return Err(format!("the id \"{id}\" is there twice"));
            }
        }
        for set in &self.sets {
            for button in &set.buttons {
                let commands = match button {
                    SetButton::Command(id) => std::slice::from_ref(id),
                    SetButton::List(list) if list.name.trim().is_empty() => {
                        return Err(format!(
                            "the set \"{}\" has a list without a name",
                            set.name
                        ));
                    }
                    SetButton::List(list) => &list.commands,
                };
                if let Some(id) = commands.iter().find(|id| !ids.contains(&("command", *id))) {
                    return Err(format!(
                        "the set \"{}\" has a button for \"{id}\", and no command has that id",
                        set.name
                    ));
                }
            }
        }
        Ok(())
    }
}

#[derive(Clone, Debug)]
pub struct LibraryFile(TextFile);

impl LibraryFile {
    /// `None` if the system doesn't say where the user's settings go.
    pub fn find() -> Option<Self> {
        Some(Self::at(folder()?.join(NAME)))
    }

    pub fn at(path: PathBuf) -> Self {
        Self(TextFile::at(path))
    }

    pub fn path(&self) -> &Path {
        self.0.path()
    }

    /// The starter sets if there is no file yet. The error is a sentence for the user.
    pub fn read(&self) -> Result<Library, String> {
        match self.0.text()? {
            Some(text) => read(&text),
            None => Ok(Library::starter().clone()),
        }
    }

    /// Writes a file with the starter sets, unless there is a file already.
    pub fn create(&self) -> Result<(), String> {
        match self.0.text()? {
            Some(_) => Ok(()),
            None => self.0.write(STARTER),
        }
    }

    /// Changes what is in the file now, and returns all of it. Comments and every entry that stays
    /// the same are kept as they are. A file with a mistake in it is left alone.
    pub fn change(&self, change: impl FnOnce(&mut Library)) -> Result<Library, String> {
        // Two changes at once would each write back what they read.
        static CHANGING: Mutex<()> = Mutex::new(());
        let _one_at_a_time = CHANGING.lock().unwrap_or_else(|error| error.into_inner());

        let text = self.0.text()?.unwrap_or_else(|| STARTER.into());
        let old = read(&text)?;
        let mut new = old.clone();
        change(&mut new);
        if new == old {
            return Ok(new);
        }
        new.check()
            .map_err(|error| format!("{NAME} did not change, because {error}."))?;
        let mut document: DocumentMut =
            text.parse().map_err(|error| mistake(NAME, &text, &error))?;
        write_entries(NAME, &mut document, "command", &old.commands, &new.commands)?;
        write_entries(NAME, &mut document, "set", &old.sets, &new.sets)?;
        self.0.write(&document.to_string())?;
        Ok(new)
    }
}

fn read(text: &str) -> Result<Library, String> {
    let library: Library = parse(NAME, text)?;
    library
        .check()
        .map_err(|error| format!("{NAME}: {error}."))?;
    Ok(library)
}

impl Entry for SavedCommand {
    fn id(&self) -> &str {
        &self.id
    }
}

impl Entry for ButtonSet {
    fn id(&self) -> &str {
        &self.id
    }
}

#[cfg(test)]
mod tests {
    use CommandPiece::{Ask, Pause, Tag, Text};

    use super::*;

    fn text(text: &str) -> CommandPiece {
        Text(text.into())
    }

    #[test]
    fn text_has_keys_pauses_and_questions() {
        let parse = |text| CommandText::parse(text).unwrap().0;
        assert_eq!(parse("show version"), [text("show version")]);
        assert_eq!(parse(r"a\r\n\t\e\\\x03é"), [text("a\r\n\t\x1b\\\x03é")]);
        assert_eq!(
            parse(r"a\p\pb"),
            [
                text("a"),
                Pause(CommandText::PAUSE),
                Pause(CommandText::PAUSE),
                text("b")
            ]
        );
        let ask = |label: &str, start: &str| Ask {
            label: label.into(),
            start: start.into(),
        };
        assert_eq!(
            parse("int {ask:Port}, {ask: Unit =a=b}:{tag};"),
            [
                text("int "),
                ask("Port", ""),
                text(", "),
                ask("Unit", "a=b"),
                text(":"),
                Tag,
                text(";")
            ]
        );
        // Scripts have braces of their own.
        let awk = "awk '{print $1}' ${a} {";
        assert_eq!(parse(awk), [text(awk)]);
        assert_eq!(parse(""), []);

        let twice = CommandText::parse("{ask:A=1}{ask:B}{ask:A=2}").unwrap();
        assert_eq!(twice.asks(), [("A", "1"), ("B", "")]);
    }

    #[test]
    fn mistakes_in_text_are_explained() {
        for (text, expected) in [
            (r"a\", "backslash"),
            (r"a\q", "backslash"),
            (r"\x", "digits"),
            (r"\xé9", "digits"),
            (r"\xff", "digits"),
            ("{ask:Port", "\"}\""),
            ("{ask: =1}", "name"),
        ] {
            let error = CommandText::parse(text).unwrap_err();
            assert!(error.contains(expected), "{text}: {error}");
        }
    }

    #[test]
    fn keys_are_written_as_they_are_read() {
        for key in [
            "f5",
            "ctrl-a",
            "ctrl-alt-shift-cmd--",
            "home",
            "alt-enter",
            "shift-pageup",
        ] {
            assert_eq!(key.parse::<Key>().unwrap().to_string(), key);
        }
        assert_eq!(
            "Shift-CTRL-F1".parse::<Key>().unwrap().to_string(),
            "ctrl-shift-f1"
        );
        for key in [
            "a",
            "shift-a",
            "é",
            "-",
            "enter",
            "shift-tab",
            "",
            "hyper-a",
            "ctrl",
        ] {
            let parsed = key.parse::<Key>();
            // A word is a key that no keyboard may have.
            assert_eq!(parsed.is_err(), key != "ctrl", "{key}: {parsed:?}");
        }
    }

    fn command(id: &str) -> SetButton {
        SetButton::Command(id.into())
    }

    fn list(commands: &[&str]) -> SetButton {
        SetButton::List(ButtonList {
            name: "List".into(),
            commands: commands.iter().map(|id| (*id).into()).collect(),
            ..ButtonList::default()
        })
    }

    #[test]
    fn buttons_move_within_a_set() {
        let set = ButtonSet {
            buttons: vec![command("a"), list(&["x", "y"]), command("b")],
            ..ButtonSet::default()
        };
        let top = ButtonPlace::top;
        let inside = |index| ButtonPlace {
            list: Some(1),
            index,
        };
        for (from, to, expected) in [
            (
                top(0),
                top(3),
                vec![list(&["x", "y"]), command("b"), command("a")],
            ),
            (
                top(2),
                top(0),
                vec![command("b"), command("a"), list(&["x", "y"])],
            ),
            (top(0), top(0), set.buttons.clone()),
            (top(0), top(1), set.buttons.clone()),
            (
                top(0),
                inside(1),
                vec![list(&["x", "a", "y"]), command("b")],
            ),
            (
                inside(0),
                top(0),
                vec![command("x"), command("a"), list(&["y"]), command("b")],
            ),
            (
                inside(0),
                top(9),
                vec![command("a"), list(&["y"]), command("b"), command("x")],
            ),
            (
                inside(1),
                inside(0),
                vec![command("a"), list(&["y", "x"]), command("b")],
            ),
            (
                inside(0),
                inside(2),
                vec![command("a"), list(&["y", "x"]), command("b")],
            ),
            // These can't be done.
            (top(1), inside(0), set.buttons.clone()),
            (top(7), top(0), set.buttons.clone()),
        ] {
            let mut moved = set.clone();
            moved.move_button(from, to);
            assert_eq!(moved.buttons, expected, "{from:?} to {to:?}");
        }
    }

    #[test]
    fn a_key_depends_on_the_set() {
        let key: Key = "f5".parse().unwrap();
        let with_key = |id: &str, everywhere| SavedCommand {
            id: id.into(),
            name: id.into(),
            does: Does::Action("reconnect".into()),
            color: Mark::None,
            confirm: false,
            key: Some(key.clone()),
            key_everywhere: everywhere,
        };
        let set = |id: &str, buttons| ButtonSet {
            id: id.into(),
            name: id.into(),
            buttons,
            ..ButtonSet::default()
        };
        let library = Library {
            commands: vec![
                with_key("all", true),
                with_key("a", false),
                with_key("b", false),
            ],
            sets: vec![
                set("one", vec![command("a")]),
                set("two", vec![list(&["b"])]),
                set("three", vec![]),
            ],
        };
        let found = |set: &str| library.of_key(&key, library.set(set)).unwrap().id.as_str();
        assert_eq!(
            [found("one"), found("two"), found("three")],
            ["a", "b", "all"]
        );
        assert_eq!(
            library.of_key(&"f6".parse().unwrap(), library.set("one")),
            None
        );

        let same = |id, everywhere, sets: &[&str]| {
            let same = library.same_key(&with_key(id, everywhere), sets);
            same.map(|command| command.id.as_str())
        };
        assert_eq!(same("new", true, &["three"]), Some("all"));
        assert_eq!(same("new", false, &["three"]), None);
        assert_eq!(same("new", false, &["two", "three"]), Some("b"));
        assert_eq!(same("a", false, &["one"]), None);
    }
}
