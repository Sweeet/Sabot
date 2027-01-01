//! The user's settings while the app runs. The file is only ever touched in the background.

use std::collections::HashSet;
use std::path::Path;

use engine::{Highlight, HighlightColor, Highlights, Rgb};
use gpui::{App, AsyncApp, BorrowAppContext as _, Global, SharedString};
use settings::{Color, Find, Keys, Log, SessionSettings, Settings, SettingsFile, Terminal, Web};

use crate::{library, logins, saved};

type Change = Box<dyn Fn(&mut Settings) + Send>;

#[derive(Default)]
pub struct Preferences {
    /// `None` in tests, and when the system doesn't say where settings go.
    file: Option<SettingsFile>,
    settings: Settings,
    /// The font to draw with instead, when the one in the settings isn't installed.
    other_font: Option<SharedString>,
    /// Empty until a session has a font of its own, and then listed once.
    installed: Installed,
    problem: Option<SharedString>,
    /// Made from the settings in the background, so they can be a moment behind.
    highlights: Highlights,
    /// Changes that aren't in the file yet.
    unsaved: Vec<Change>,
    saving: bool,
    /// How many changes there have been, to notice one that came while the file was read.
    changes: u64,
}

/// The names of the fonts on this computer.
#[derive(Default)]
enum Installed {
    #[default]
    Unknown,
    Listing,
    Known(HashSet<String>),
}

impl Global for Preferences {}

/// Reads the settings. Wait for this before opening a window, so that its look doesn't change.
pub async fn load(cx: &mut AsyncApp) {
    let file = SettingsFile::find();
    cx.update(|cx| {
        cx.set_global(Preferences {
            file: file.clone(),
            ..Preferences::default()
        });
    });
    let Some(file) = file else {
        return use_settings(Settings::default(), cx).await;
    };
    match read(file, cx).await {
        Ok(settings) => use_settings(settings, cx).await,
        Err(mistake) => {
            use_settings(Settings::default(), cx).await;
            cx.update(|cx| {
                let problem =
                    format!("{mistake} Until this is fixed, the default settings are used.");
                show_problem(problem, cx);
            });
        }
    }
}

/// Looks for changes that were made in an editor. With a mistake in the file, the settings stay as
/// they are.
pub fn reload(cx: &App) {
    let preferences = cx.global::<Preferences>();
    let Some(file) = preferences.file.clone() else {
        return;
    };
    if preferences.saving {
        return;
    }
    let changes = preferences.changes;
    cx.spawn(async move |cx| {
        let read = read(file, cx).await;
        let current = cx.update(|cx| {
            let preferences = cx.global::<Preferences>();
            // What was read is older than what the user just chose here.
            (preferences.changes == changes).then(|| preferences.settings.clone())
        });
        match read {
            Ok(settings) if current.as_ref() == Some(&settings) => {
                cx.update(|cx| {
                    let preferences = cx.global::<Preferences>();
                    // The user may have fixed a mistake by going back to what was there before.
                    if preferences.other_font.is_none() && preferences.problem.is_some() {
                        dismiss_problem(cx);
                    }
                });
            }
            Ok(settings) if current.is_some() => use_settings(settings, cx).await,
            Err(mistake) if current.is_some() => cx.update(|cx| {
                show_problem(
                    format!("{mistake} Until this is fixed, nothing changes."),
                    cx,
                );
            }),
            _ => {}
        }
    })
    .detach();
}

async fn read(file: SettingsFile, cx: &AsyncApp) -> Result<Settings, String> {
    let reading = async move { file.read() };
    cx.background_executor().spawn(reading).await
}

async fn use_settings(settings: Settings, cx: &mut AsyncApp) {
    let missing = missing_font(&settings.terminal.font, cx).await;
    let highlights = prepare(settings.highlights.clone(), cx).await;
    cx.update(|cx| {
        cx.update_global(|preferences: &mut Preferences, _| {
            preferences.settings = settings;
            preferences.other_font = (missing.is_some()).then(|| Terminal::DEFAULT_FONT.into());
            preferences.problem = missing;
            match highlights {
                Ok(highlights) => preferences.highlights = highlights,
                Err(problem) => preferences.problem = Some(problem.into()),
            }
        });
    });
}

/// Gets the highlights ready for the terminals. The settings have checked each one, so only all of
/// them together can be too much.
async fn prepare(highlights: settings::Highlights, cx: &AsyncApp) -> Result<Highlights, String> {
    let preparing = async move { Highlights::new(highlights.active().flat_map(each).collect()) };
    let prepared = cx.background_executor().spawn(preparing).await;
    prepared.map_err(|invalid| format!("The highlights can't be used: {}.", invalid.reason))
}

/// One for each word.
fn each(highlight: &settings::Highlight) -> Vec<Highlight> {
    let (texts, regex) = match &highlight.find {
        Find::Words(words) => (words.as_slice(), false),
        Find::Regex(text) => (std::slice::from_ref(text), true),
    };
    let color = highlight.color.map(|color| match color {
        settings::HighlightColor::Named(index) => HighlightColor::Named(index),
        settings::HighlightColor::Exact(Color { r, g, b }) => {
            HighlightColor::Exact(Rgb { r, g, b })
        }
    });
    let each = texts.iter().map(|text| Highlight {
        text: text.clone(),
        regex,
        match_case: highlight.match_case,
        color,
        bold: highlight.bold,
        reverse: highlight.reverse,
    });
    each.collect()
}

/// Turns a list of highlights on or off in all terminals.
pub fn toggle_highlights(list: String, cx: &mut App) {
    change(move |settings| settings.highlights.toggle(&list), cx);
    let chosen = cx.global::<Preferences>().settings.highlights.clone();
    cx.spawn(async move |cx| {
        let prepared = prepare(chosen.clone(), cx).await;
        cx.update(|cx| {
            // Another click may have been faster.
            if cx.global::<Preferences>().settings.highlights != chosen {
                return;
            }
            match prepared {
                Ok(highlights) => cx.update_global(|preferences: &mut Preferences, _| {
                    preferences.highlights = highlights;
                }),
                Err(problem) => show_problem(problem, cx),
            }
        });
    })
    .detach();
}

/// What to tell the user if a font isn't installed.
async fn missing_font(name: &str, cx: &AsyncApp) -> Option<SharedString> {
    // Listing the fonts takes a moment, and this one ships with the app.
    if name == Terminal::DEFAULT_FONT || installed_fonts(cx).await.iter().any(|font| font == name) {
        return None;
    }
    let default = Terminal::DEFAULT_FONT;
    Some(format!("The font \"{name}\" is not installed, so {default} is used.").into())
}

pub async fn installed_fonts(cx: &AsyncApp) -> Vec<String> {
    let text_system = cx.update(|cx| cx.text_system().clone());
    let listing = async move { text_system.all_font_names() };
    cx.background_executor().spawn(listing).await
}

/// Finds out whether a session's own font is installed. Until then it is drawn as if it were.
pub fn check_font(font: &str, cx: &mut App) {
    let preferences = cx.global::<Preferences>();
    let other = font != Terminal::DEFAULT_FONT && font != preferences.settings.terminal.font;
    if !other || !matches!(preferences.installed, Installed::Unknown) {
        return;
    }
    // The settings haven't changed, so nobody has to be told.
    cx.global_mut::<Preferences>().installed = Installed::Listing;
    cx.spawn(async move |cx| {
        let fonts = installed_fonts(cx).await.into_iter().collect();
        cx.update(|cx| {
            cx.update_global(|preferences: &mut Preferences, _| {
                preferences.installed = Installed::Known(fonts);
            });
        });
    })
    .detach();
}

/// Changes settings at once, and in the file soon after.
pub fn change(change: impl Fn(&mut Settings) + Send + 'static, cx: &mut App) {
    let start = cx.update_global(|preferences: &mut Preferences, _| {
        change(&mut preferences.settings);
        preferences.changes += 1;
        if preferences.file.is_some() {
            preferences.unsaved.push(Box::new(change));
        }
        preferences.file.is_some() && !std::mem::replace(&mut preferences.saving, true)
    });
    if start {
        cx.spawn(async move |cx| save(cx).await).detach();
    }
}

/// Uses a font that is installed.
pub fn change_font(font: String, cx: &mut App) {
    cx.update_global(|preferences: &mut Preferences, _| {
        if preferences.other_font.take().is_some() {
            preferences.problem = None;
        }
    });
    change(move |settings| settings.terminal.font = font.clone(), cx);
}

/// Writes changes one batch after another, so that an older one never ends up last.
async fn save(cx: &mut AsyncApp) {
    loop {
        let batch = cx.update(|cx| {
            cx.update_global(|preferences: &mut Preferences, _| {
                let changes = std::mem::take(&mut preferences.unsaved);
                preferences.saving = !changes.is_empty();
                (preferences.file.clone())
                    .filter(|_| preferences.saving)
                    .map(|file| (file, changes))
            })
        });
        let Some((file, changes)) = batch else {
            return;
        };
        let writing = async move {
            file.change(|settings| changes.iter().for_each(|change| change(settings)))
        };
        if let Err(error) = cx.background_executor().spawn(writing).await {
            let problem = format!("{error} The change is not saved.");
            cx.update(|cx| show_problem(problem, cx));
        }
    }
}

/// Opens the file in a text editor, and creates it first if needed.
pub fn open_file(cx: &App) {
    let Some(file) = cx.global::<Preferences>().file.clone() else {
        return;
    };
    cx.spawn(async move |cx| {
        let created = file.clone();
        let creating = async move { created.create() };
        let result = cx.background_executor().spawn(creating).await;
        cx.update(|cx| match result {
            Ok(()) => open_in_editor(file.path(), cx),
            Err(error) => show_problem(error, cx),
        });
    })
    .detach();
}

pub fn open_sessions_file(cx: &mut App) {
    if let Some(path) = saved::path(cx) {
        open_in_editor(&path, cx);
    }
}

pub fn open_credentials_file(cx: &mut App) {
    if let Some(path) = logins::path(cx) {
        open_in_editor(&path, cx);
    }
}

/// Creates the file first if needed, with the starter sets.
pub fn open_commands_file(cx: &mut App) {
    let Some(file) = library::file(cx) else {
        return;
    };
    cx.spawn(async move |cx| {
        let created = file.clone();
        let creating = async move { created.create() };
        let result = cx.background_executor().spawn(creating).await;
        cx.update(|cx| match result {
            Ok(()) => open_in_editor(file.path(), cx),
            Err(error) => show_problem(error, cx),
        });
    })
    .detach();
}

fn open_in_editor(path: &Path, cx: &mut App) {
    // Windows and macOS often have no program for .toml files, and then opening one does nothing.
    let mut command = if cfg!(windows) {
        std::process::Command::new("notepad.exe")
    } else if cfg!(target_os = "macos") {
        let mut open = std::process::Command::new("open");
        open.arg("-t");
        open
    } else {
        return cx.open_with_system(path);
    };
    if let Err(error) = command.arg(path).spawn() {
        let path = path.display();
        show_problem(format!("Could not open {path}: {error}."), cx);
    }
}

pub fn show_problem(problem: String, cx: &mut App) {
    cx.update_global(|preferences: &mut Preferences, _| preferences.problem = Some(problem.into()));
}

pub fn dismiss_problem(cx: &mut App) {
    cx.update_global(|preferences: &mut Preferences, _| preferences.problem = None);
}

impl Preferences {
    pub fn problem(&self) -> Option<&SharedString> {
        self.problem.as_ref()
    }

    pub fn terminal(&self) -> &Terminal {
        &self.settings.terminal
    }

    pub fn keys(&self) -> &Keys {
        &self.settings.keys
    }

    /// What they are for a session, with what it and its folders set in their place.
    pub fn for_session(&self, own: &SessionSettings) -> Settings {
        self.settings.with(own)
    }

    pub fn files(&self) -> &settings::Files {
        &self.settings.files
    }

    pub fn start(&self) -> settings::Start {
        self.settings.start
    }

    pub fn log(&self) -> &Log {
        &self.settings.log
    }

    pub fn web(&self) -> &Web {
        &self.settings.web
    }

    /// The lists that the user can turn on and off.
    pub fn highlight_lists(&self) -> &settings::Highlights {
        &self.settings.highlights
    }

    /// What the terminals make stand out.
    pub fn highlights(&self) -> &Highlights {
        &self.highlights
    }

    /// What to draw a terminal with that should have this font.
    pub fn drawn_font(&self, font: &str) -> SharedString {
        let missing = match &self.installed {
            _ if font == Terminal::DEFAULT_FONT => false,
            _ if font == self.settings.terminal.font => {
                return (self.other_font.clone()).unwrap_or_else(|| font.to_owned().into());
            }
            Installed::Known(fonts) => !fonts.contains(font),
            _ => false,
        };
        let font = if missing {
            Terminal::DEFAULT_FONT
        } else {
            font
        };
        font.to_owned().into()
    }
}

#[cfg(test)]
mod tests {
    use std::fs;

    use gpui::TestAppContext;

    use super::*;

    fn start(cx: &mut TestAppContext) -> (tempfile::TempDir, SettingsFile) {
        let folder = tempfile::tempdir().unwrap();
        let file = SettingsFile::at(folder.path().join("settings.toml"));
        let preferences = Preferences {
            file: Some(file.clone()),
            ..Preferences::default()
        };
        cx.update(|cx| cx.set_global(preferences));
        (folder, file)
    }

    fn size(cx: &mut TestAppContext) -> f32 {
        cx.read_global(|preferences: &Preferences, _| preferences.terminal().font_size)
    }

    fn problem(cx: &mut TestAppContext) -> String {
        cx.read_global(|preferences: &Preferences, _| {
            preferences
                .problem()
                .map_or(String::new(), |problem| problem.to_string())
        })
    }

    #[gpui::test]
    fn the_last_of_many_quick_changes_is_saved(cx: &mut TestAppContext) {
        let (_folder, file) = start(cx);
        for step in 0..20 {
            cx.update(|cx| change(|settings| settings.terminal.font_size += 1., cx));
            // The file can't be older than what was just chosen.
            cx.update(|cx| reload(cx));
            assert_eq!(size(cx), 14. + step as f32);
        }
        cx.run_until_parked();
        assert_eq!(size(cx), 33.);
        assert_eq!(file.read().unwrap().terminal.font_size, 33.);
    }

    #[gpui::test]
    fn picks_up_changes_from_an_editor(cx: &mut TestAppContext) {
        let (_folder, file) = start(cx);
        let edit = |text: &str, cx: &mut TestAppContext| {
            fs::write(file.path(), text).unwrap();
            cx.update(|cx| reload(cx));
            cx.run_until_parked();
        };
        edit("[terminal]\nfont_size = 20\n", cx);
        assert_eq!((size(cx), problem(cx)), (20., String::new()));

        // Nothing changes until a mistake is fixed, and a change made here is not saved over it.
        edit("[terminal]\nfont_size = 2000\n", cx);
        assert_eq!(size(cx), 20.);
        assert!(problem(cx).contains("line 2"), "{}", problem(cx));
        cx.update(|cx| change(|settings| settings.terminal.font_size = 21., cx));
        cx.run_until_parked();
        assert_eq!(size(cx), 21.);
        assert!(problem(cx).contains("not saved"), "{}", problem(cx));

        edit("[terminal]\nfont_size = 21\n", cx);
        assert_eq!((size(cx), problem(cx)), (21., String::new()));

        // The test system has no fonts.
        edit("[terminal]\nfont = \"Nonesuch\"\n", cx);
        assert!(problem(cx).contains("Nonesuch"), "{}", problem(cx));
        cx.read_global(|preferences: &Preferences, _| {
            assert_eq!(preferences.drawn_font("Nonesuch"), Terminal::DEFAULT_FONT);
            assert_eq!(preferences.drawn_font("Another"), "Another");
        });
        // A session's own font is looked for when it is needed.
        cx.update(|cx| check_font("Another", cx));
        cx.run_until_parked();
        cx.read_global(|preferences: &Preferences, _| {
            assert_eq!(preferences.drawn_font("Another"), Terminal::DEFAULT_FONT);
        });
    }
}
