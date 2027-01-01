//! The user's saved sessions while the app runs. The file is only ever touched in the background.

use std::sync::Arc;

use gpui::{App, AsyncApp, BorrowAppContext as _, Global, SharedString};
use settings::{Sessions, SessionsFile};

type Change = Box<dyn FnOnce(&mut Sessions) + Send>;

#[derive(Default)]
pub struct Saved {
    /// `None` in tests, and when the system doesn't say where settings go.
    file: Option<SessionsFile>,
    sessions: Arc<Sessions>,
    problem: Option<SharedString>,
    /// Changes that aren't in the file yet.
    unsaved: Vec<Change>,
    saving: bool,
    /// How many changes there have been, to notice one that came while the file was read.
    changes: u64,
}

impl Global for Saved {}

impl Saved {
    pub fn sessions(&self) -> &Arc<Sessions> {
        &self.sessions
    }

    pub fn problem(&self) -> Option<&SharedString> {
        self.problem.as_ref()
    }
}

/// Reads the sessions. Wait for this before opening a window, so that they are there at once.
pub async fn load(cx: &mut AsyncApp) {
    let file = SessionsFile::find();
    let reading = file.clone();
    let read = async move { reading.map_or(Ok(Sessions::default()), |file| file.read()) };
    let (sessions, problem) = match cx.background_executor().spawn(read).await {
        Ok(sessions) => (sessions, None),
        Err(mistake) => (Sessions::default(), Some(not_read(&mistake))),
    };
    cx.update(|cx| {
        cx.set_global(Saved {
            file,
            sessions: Arc::new(sessions),
            problem,
            ..Saved::default()
        });
    });
}

fn not_read(mistake: &str) -> SharedString {
    format!("{mistake} Until this is fixed, no change to sessions is saved.").into()
}

/// Looks for changes that were made in an editor. With a mistake in the file, the sessions stay as
/// they are.
pub fn reload(cx: &App) {
    let saved = cx.global::<Saved>();
    let Some(file) = saved.file.clone().filter(|_| !saved.saving) else {
        return;
    };
    let changes = saved.changes;
    cx.spawn(async move |cx| {
        let reading = async move { file.read() };
        let read = cx.background_executor().spawn(reading).await;
        cx.update(|cx| {
            let saved = cx.global::<Saved>();
            // What was read is older than what the user just did here.
            if saved.changes != changes {
                return;
            }
            let (sessions, problem) = match read {
                Ok(sessions) if sessions == *saved.sessions => (None, None),
                Ok(sessions) => (Some(Arc::new(sessions)), None),
                Err(mistake) => (None, Some(not_read(&mistake))),
            };
            if sessions.is_some() || problem != saved.problem {
                cx.update_global(|saved: &mut Saved, _| {
                    saved.sessions = sessions.unwrap_or_else(|| saved.sessions.clone());
                    saved.problem = problem;
                });
            }
        });
    })
    .detach();
}

/// Changes sessions at once, and in the file soon after. The change runs twice, because the file may
/// have been edited meanwhile.
pub fn change(change: impl Fn(&mut Sessions) + Send + 'static, cx: &mut App) {
    let start = cx.update_global(|saved: &mut Saved, _| {
        change(Arc::make_mut(&mut saved.sessions));
        saved.changes += 1;
        if saved.file.is_some() {
            saved.unsaved.push(Box::new(change));
        }
        saved.file.is_some() && !std::mem::replace(&mut saved.saving, true)
    });
    if start {
        cx.spawn(async move |cx| save(cx).await).detach();
    }
}

/// Writes changes one batch after another, so that an older one never ends up last.
async fn save(cx: &mut AsyncApp) {
    loop {
        let batch = cx.update(|cx| {
            cx.update_global(|saved: &mut Saved, _| {
                let changes = std::mem::take(&mut saved.unsaved);
                saved.saving = !changes.is_empty();
                (saved.file.clone())
                    .filter(|_| saved.saving)
                    .map(|file| (file, changes))
            })
        });
        let Some((file, changes)) = batch else {
            return;
        };
        let writing = async move {
            file.change(|sessions| changes.into_iter().for_each(|change| change(sessions)))
        };
        if let Err(error) = cx.background_executor().spawn(writing).await {
            cx.update(|cx| show_problem(format!("{error} The change is not saved."), cx));
        }
    }
}

/// Who uses something, as the start of a sentence, such as "2 sessions and one template". `None` if
/// nobody does.
pub fn users(sessions: usize, templates: usize) -> Option<String> {
    let count = |number: usize, what: &str| match number {
        0 => None,
        1 => Some(format!("one {what}")),
        number => Some(format!("{number} {what}s")),
    };
    let both = [count(sessions, "session"), count(templates, "template")];
    let text = both.into_iter().flatten().collect::<Vec<_>>().join(" and ");
    let first = text.chars().next()?;
    Some(first.to_uppercase().chain(text.chars().skip(1)).collect())
}

pub fn show_problem(problem: String, cx: &mut App) {
    cx.update_global(|saved: &mut Saved, _| saved.problem = Some(problem.into()));
}

pub fn dismiss_problem(cx: &mut App) {
    cx.update_global(|saved: &mut Saved, _| saved.problem = None);
}

/// The file, to open it in an editor.
pub fn path(cx: &App) -> Option<std::path::PathBuf> {
    Some(cx.global::<Saved>().file.as_ref()?.path().into())
}

#[cfg(test)]
mod tests {
    use gpui::TestAppContext;
    use settings::SavedSession;

    use super::*;

    fn add(id: &str, cx: &mut TestAppContext) {
        let session = SavedSession {
            id: id.into(),
            name: id.into(),
            ..SavedSession::default()
        };
        cx.update(|cx| change(move |all| all.put_session(session.clone()), cx));
    }

    #[gpui::test]
    fn changes_here_and_in_an_editor_both_count(cx: &mut TestAppContext) {
        let folder = tempfile::tempdir().unwrap();
        let file = SessionsFile::at(folder.path().join("sessions.toml"));
        let saved = Saved {
            file: Some(file.clone()),
            ..Saved::default()
        };
        cx.update(|cx| cx.set_global(saved));
        for id in ["a", "b", "c"] {
            add(id, cx);
            // The file can't be older than what was just done here.
            cx.update(|cx| reload(cx));
            let count = cx.read_global(|saved: &Saved, _| saved.sessions.sessions.len());
            assert_eq!(count, file.read().unwrap().sessions.len() + 1);
            cx.run_until_parked();
        }
        file.change(|all| all.remove("b")).unwrap();
        cx.update(|cx| reload(cx));
        cx.run_until_parked();
        cx.read_global(|saved: &Saved, _| {
            assert_eq!(**saved.sessions(), file.read().unwrap());
            assert_eq!(saved.sessions.sessions.len(), 2);
        });

        // Nothing is written over a mistake, and fixing it ends the message.
        let good = std::fs::read_to_string(file.path()).unwrap();
        std::fs::write(file.path(), "[[session]]\n").unwrap();
        cx.update(|cx| reload(cx));
        cx.run_until_parked();
        cx.read_global(|saved: &Saved, _| assert_eq!(saved.sessions.sessions.len(), 2));
        add("d", cx);
        cx.run_until_parked();
        cx.read_global(|saved: &Saved, _| {
            let problem = saved.problem().unwrap();
            assert!(problem.contains("not saved"), "{problem}");
        });
        std::fs::write(file.path(), good).unwrap();
        cx.update(|cx| reload(cx));
        cx.run_until_parked();
        cx.read_global(|saved: &Saved, _| {
            assert_eq!(saved.problem(), None);
            assert_eq!(saved.sessions.sessions.len(), 2);
        });
    }
}
