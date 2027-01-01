//! The user's saved commands and button sets while the app runs. The file is only ever touched in
//! the background.

use std::sync::Arc;

use engine::TypedPart;
use gpui::{App, AsyncApp, BorrowAppContext as _, Global, Keystroke, Modifiers, SharedString};
use gpui_kit::component::kbd::Kbd;
use settings::{CommandPiece, CommandText, Key, LibraryFile, SavedCommand};

use crate::workspace::actions;

type Change = Box<dyn FnOnce(&mut settings::Library) + Send>;

pub struct Library {
    /// `None` in tests, and when the system doesn't say where settings go.
    file: Option<LibraryFile>,
    library: Arc<settings::Library>,
    problem: Option<SharedString>,
    /// Changes that aren't in the file yet.
    unsaved: Vec<Change>,
    saving: bool,
    /// How many changes there have been, to notice one that came while the file was read.
    changes: u64,
}

impl Global for Library {}

/// The starter sets.
impl Default for Library {
    fn default() -> Self {
        Self {
            file: None,
            library: Arc::new(settings::Library::starter().clone()),
            problem: None,
            unsaved: vec![],
            saving: false,
            changes: 0,
        }
    }
}

pub fn get(cx: &App) -> &Arc<settings::Library> {
    &cx.global::<Library>().library
}

pub fn problem(cx: &App) -> Option<&SharedString> {
    cx.global::<Library>().problem.as_ref()
}

pub fn dismiss_problem(cx: &mut App) {
    cx.update_global(|library: &mut Library, _| library.problem = None);
}

/// To open it in an editor.
pub fn file(cx: &App) -> Option<LibraryFile> {
    cx.global::<Library>().file.clone()
}

/// Reads the library. Wait for this before opening a window, so that the buttons are there at once.
pub async fn load(cx: &mut AsyncApp) {
    let file = LibraryFile::find();
    let reading = file.clone();
    let read = async move { reading.map(|file| file.read()) };
    let read = cx.background_executor().spawn(read).await;
    let mut library = Library {
        file,
        ..Library::default()
    };
    match read {
        Some(Ok(read)) => library.library = Arc::new(read),
        Some(Err(mistake)) => library.problem = Some(not_read(&mistake)),
        None => {}
    }
    cx.update(|cx| cx.set_global(library));
}

fn not_read(mistake: &str) -> SharedString {
    format!("{mistake} Until this is fixed, no change to commands and buttons is saved.").into()
}

/// Looks for changes that were made in an editor. With a mistake in the file, everything stays as
/// it is.
pub fn reload(cx: &App) {
    let known = cx.global::<Library>();
    let Some(file) = known.file.clone().filter(|_| !known.saving) else {
        return;
    };
    let changes = known.changes;
    cx.spawn(async move |cx| {
        let reading = async move { file.read() };
        let read = cx.background_executor().spawn(reading).await;
        cx.update(|cx| {
            let known = cx.global::<Library>();
            // What was read is older than what the user just did here.
            if known.changes != changes {
                return;
            }
            let (library, problem) = match read {
                Ok(library) => (Arc::new(library), None),
                Err(mistake) => (known.library.clone(), Some(not_read(&mistake))),
            };
            if library != known.library || problem != known.problem {
                cx.update_global(|known: &mut Library, _| {
                    known.library = library;
                    known.problem = problem;
                });
            }
        });
    })
    .detach();
}

/// Changes the library at once, and the file soon after. The change runs twice, because the file
/// may have been edited meanwhile.
pub fn change(change: impl Fn(&mut settings::Library) + Send + 'static, cx: &mut App) {
    let start = cx.update_global(|known: &mut Library, _| {
        change(Arc::make_mut(&mut known.library));
        known.changes += 1;
        if known.file.is_some() {
            known.unsaved.push(Box::new(change));
        }
        known.file.is_some() && !std::mem::replace(&mut known.saving, true)
    });
    if start {
        cx.spawn(async move |cx| save(cx).await).detach();
    }
}

/// Writes changes one batch after another, so that an older one never ends up last.
async fn save(cx: &mut AsyncApp) {
    loop {
        let batch = cx.update(|cx| {
            cx.update_global(|known: &mut Library, _| {
                let changes = std::mem::take(&mut known.unsaved);
                known.saving = !changes.is_empty();
                let file = known.file.clone().filter(|_| known.saving);
                file.map(|file| (file, changes))
            })
        });
        let Some((file, changes)) = batch else {
            return;
        };
        let writing = async move {
            file.change(|library| changes.into_iter().for_each(|change| change(library)))
        };
        if let Err(error) = cx.background_executor().spawn(writing).await {
            cx.update(|cx| {
                cx.update_global(|known: &mut Library, _| {
                    known.problem = Some(format!("{error} The change is not saved.").into());
                });
            });
        }
    }
}

/// The key that was pressed, as the library knows it.
pub fn key_of(keystroke: &Keystroke) -> Key {
    let held = keystroke.modifiers;
    Key {
        ctrl: held.control,
        alt: held.alt,
        shift: held.shift,
        cmd: held.platform,
        key: keystroke.key.to_lowercase(),
    }
}

/// A key as people read it.
pub fn key_label(key: &Key) -> String {
    Kbd::format(&Keystroke {
        modifiers: Modifiers {
            control: key.ctrl,
            alt: key.alt,
            shift: key.shift,
            platform: key.cmd,
            function: false,
        },
        key: key.key.clone(),
        key_char: None,
    })
}

/// What a button or a row is called. It ends in "…" when it asks something first.
pub fn name(command: &SavedCommand) -> String {
    let asks = command.text().is_some_and(|text| !text.asks().is_empty());
    match asks && !command.name.ends_with('…') {
        true => format!("{}…", command.name),
        false => command.name.clone(),
    }
}

/// What a command does, in a few words.
pub fn summary(command: &SavedCommand) -> String {
    match &command.does {
        settings::Does::Send { text, .. } => text.clone(),
        settings::Does::Action(action) => match actions::named(action) {
            Some((label, _)) => label.into(),
            None => format!("Unknown action \"{action}\""),
        },
    }
}

/// Exactly what a command does, for a tooltip.
pub fn describe(command: &SavedCommand) -> String {
    let mut about = match command.text() {
        Some(text) => {
            let enter = text.0.last().is_some_and(ends_with_enter);
            let end = if enter { "" } else { "\nEnter is not pressed." };
            format!("Sends: {}{end}", written_out(&text, &[]))
        }
        None => summary(command),
    };
    if command.confirm {
        about.push_str("\nAsks before sending.");
    }
    if let Some(key) = &command.key {
        about = format!("{about}\nKey: {}", key_label(key));
    }
    about
}

fn ends_with_enter(piece: &CommandPiece) -> bool {
    matches!(piece, CommandPiece::Text(text) if text.ends_with('\r'))
}

/// What a command sends, for people: with new lines for Enter, except at the end, and with names
/// for everything else that can't be seen. Values that aren't there yet show what is asked for.
pub fn written_out(text: &CommandText, answers: &[(String, String)]) -> String {
    let mut all = String::new();
    for piece in &text.0 {
        match piece {
            CommandPiece::Text(text) => {
                for char in text.chars() {
                    match char {
                        '\r' => all.push('\n'),
                        '\x1b' => all.push_str("[Escape]"),
                        '\t' => all.push_str("[Tab]"),
                        '\x7f' => all.push_str("[Delete]"),
                        // Ctrl+A is 1.
                        char if char.is_control() => {
                            let letter = char::from(char as u8 + b'@');
                            all.push_str(&format!("[Ctrl+{letter}]"));
                        }
                        char => all.push(char),
                    }
                }
            }
            CommandPiece::Pause(time) => {
                all.push_str(&format!("[wait {} s]", time.as_secs()));
            }
            CommandPiece::Ask { label, .. } => match answer(answers, label) {
                Some(answer) if !answer.is_empty() => all.push_str(answer),
                _ => all.push_str(&format!("[{label}]")),
            },
            CommandPiece::Tag => all.push_str("[tag]"),
        }
    }
    all.truncate(all.trim_end_matches('\n').len());
    all
}

fn answer<'a>(answers: &'a [(String, String)], label: &str) -> Option<&'a str> {
    let answer = answers.iter().find(|(known, _)| known == label);
    answer.map(|(_, answer)| &**answer)
}

/// What the session types, with the user's answers in their places.
pub fn fill(text: &CommandText, answers: &[(String, String)], tag: u32) -> Vec<TypedPart> {
    let part = |piece: &CommandPiece| match piece {
        CommandPiece::Text(text) => TypedPart::Text(text.clone()),
        CommandPiece::Pause(time) => TypedPart::Pause(*time),
        CommandPiece::Ask { label, .. } => {
            let answer = answer(answers, label).unwrap_or_default();
            // It can be pasted, and must not press keys by itself.
            TypedPart::Text(answer.replace(char::is_control, ""))
        }
        CommandPiece::Tag => TypedPart::Text(tag.to_string()),
    };
    text.0.iter().map(part).collect()
}

#[cfg(test)]
mod tests {
    use gpui::TestAppContext;

    use super::*;

    #[test]
    fn answers_go_in_as_plain_text() {
        let text = CommandText::parse(r"int {ask:Port}\r\p{tag}{ask:Port}{ask:Other}").unwrap();
        let answers = [("Port".to_owned(), "a\\r\r\x03b".to_owned())];
        let typed = |text: &str| TypedPart::Text(text.into());
        let expected = [
            typed("int "),
            typed("a\\rb"),
            typed("\r"),
            TypedPart::Pause(CommandText::PAUSE),
            typed("7"),
            typed("a\\rb"),
            typed(""),
        ];
        assert_eq!(fill(&text, &answers, 7), expected);
    }

    #[test]
    fn everything_that_is_sent_can_be_read() {
        let text = CommandText::parse(r"\x03\e\pint {ask:Port}\rshut {ask:B}{tag}\r").unwrap();
        let answers = [("Port".to_owned(), "1/1".to_owned())];
        assert_eq!(
            written_out(&text, &answers),
            "[Ctrl+C][Escape][wait 1 s]int 1/1\nshut [B][tag]"
        );
    }

    #[test]
    fn the_starter_sets_only_use_what_there_is() {
        for command in &settings::Library::starter().commands {
            assert!(!summary(command).starts_with("Unknown"), "{}", command.name);
            assert!(!describe(command).is_empty());
        }
    }

    #[gpui::test]
    fn changes_here_and_in_an_editor_both_count(cx: &mut TestAppContext) {
        let folder = tempfile::tempdir().unwrap();
        let file = LibraryFile::at(folder.path().join("commands.toml"));
        let library = Library {
            file: Some(file.clone()),
            ..Library::default()
        };
        cx.update(|cx| cx.set_global(library));
        cx.update(|cx| change(|all| all.remove_set("linux"), cx));
        // The file can't be older than what was just done here.
        cx.update(|cx| reload(cx));
        cx.run_until_parked();
        file.change(|all| all.remove_set("tl1")).unwrap();
        cx.update(|cx| reload(cx));
        cx.run_until_parked();
        let now = cx.update(|cx| get(cx).clone());
        assert_eq!(*now, file.read().unwrap());
        assert_eq!(now.sets.len(), settings::Library::starter().sets.len() - 2);

        // Nothing is written over a mistake, and fixing it ends the message.
        let good = std::fs::read_to_string(file.path()).unwrap();
        std::fs::write(file.path(), "[[set]]\n").unwrap();
        cx.update(|cx| change(|all| all.remove_set("general"), cx));
        cx.run_until_parked();
        assert!(cx.update(|cx| problem(cx).unwrap().contains("not saved")));
        std::fs::write(file.path(), good).unwrap();
        cx.update(|cx| reload(cx));
        cx.run_until_parked();
        cx.update(|cx| assert_eq!((problem(cx), get(cx)), (None, &now)));
    }
}
