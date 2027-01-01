//! Saves the output that tabs already hold: one tab as a text file, or several as a zip with a
//! text file for each.

use std::collections::HashSet;
use std::io::{self, BufWriter, Write};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::time::{Duration, Instant};

use engine::History;
use gpui::{
    Context, Entity, InteractiveElement as _, IntoElement, ParentElement as _, Render,
    SharedString, StatefulInteractiveElement as _, Styled as _, WeakEntity, Window, div, px,
};
use gpui_kit::component::{ActiveTheme as _, tooltip::Tooltip};
use jiff::ZonedDateTime;
use zip::write::SimpleFileOptions;

use crate::file_names;
use crate::panel::small_button;
use crate::session_log;
use crate::session_view::SessionView;

/// Saving that is done sooner shows no progress.
const SHORT: Duration = Duration::from_millis(300);

/// Shows how it goes at the end of the tab bar.
#[derive(Default)]
pub struct OutputSaver(State);

#[derive(Default)]
enum State {
    #[default]
    Idle,
    /// The dialog is open.
    Choosing,
    Saving {
        progress: Arc<Progress>,
        started: Instant,
    },
    Saved(PathBuf),
    Failed(SharedString),
}

/// Shared with the background.
#[derive(Default)]
struct Progress {
    percent: AtomicU32,
    cancelled: AtomicBool,
}

/// The output of one tab.
struct Output {
    /// Without an ending.
    name: String,
    history: History,
}

impl OutputSaver {
    /// Only one at a time.
    pub fn is_busy(&self) -> bool {
        matches!(self.0, State::Choosing | State::Saving { .. })
    }

    /// Whether there is anything to tell.
    pub fn is_idle(&self) -> bool {
        matches!(self.0, State::Idle)
    }

    pub fn save_one(&mut self, tab: &Entity<SessionView>, cx: &mut Context<Self>) {
        let now = ZonedDateTime::now();
        let name = file_names::for_output(&tab.read(cx).labels(cx), &now);
        self.choose(vec![tab.downgrade()], format!("{name}.txt"), false, cx);
    }

    /// Into one zip.
    pub fn save_all(&mut self, tabs: Vec<WeakEntity<SessionView>>, cx: &mut Context<Self>) {
        let name = file_names::for_all_output(&ZonedDateTime::now());
        self.choose(tabs, format!("{name}.zip"), true, cx);
    }

    /// Asks where to save it.
    fn choose(
        &mut self,
        tabs: Vec<WeakEntity<SessionView>>,
        name: String,
        zip: bool,
        cx: &mut Context<Self>,
    ) {
        if self.is_busy() || tabs.is_empty() {
            return;
        }
        self.0 = State::Choosing;
        cx.notify();
        let folder = session_log::folder(cx).unwrap_or_default();
        cx.spawn(async move |this, cx| {
            // A dialog can't start in a folder that isn't there.
            let created = folder.clone();
            let creating = async move { std::fs::create_dir_all(created) };
            let _ = cx.background_executor().spawn(creating).await;
            let chosen = cx.update(|cx| cx.prompt_for_new_path(&folder, Some(&name)));
            let path = match chosen.await {
                Ok(Ok(path)) => path,
                // Some Linux desktops have no such dialog.
                _ => Some(folder.join(&name)),
            };
            // This fails when the window has closed.
            let _ = this.update(cx, |this, cx| match path {
                Some(path) => this.start(&tabs, path, zip, cx),
                None => this.set(State::Idle, cx),
            });
        })
        .detach();
    }

    pub fn dismiss(&mut self, cx: &mut Context<Self>) {
        if !self.is_busy() {
            self.set(State::Idle, cx);
        }
    }

    fn set(&mut self, state: State, cx: &mut Context<Self>) {
        self.0 = state;
        cx.notify();
    }

    fn start(
        &mut self,
        tabs: &[WeakEntity<SessionView>],
        path: PathBuf,
        zip: bool,
        cx: &mut Context<Self>,
    ) {
        let now = ZonedDateTime::now();
        // Asked for together, so that all of them are from the same moment.
        let tabs = tabs.iter().filter_map(WeakEntity::upgrade);
        let outputs = tabs.map(|tab| {
            let tab = tab.read(cx);
            Output {
                name: file_names::for_output(&tab.labels(cx), &now),
                history: tab.history(),
            }
        });
        let outputs: Vec<_> = outputs.collect();
        let progress = Arc::new(Progress::default());
        let started = Instant::now();
        self.set(
            State::Saving {
                progress: progress.clone(),
                started,
            },
            cx,
        );

        let writing = {
            let path = path.clone();
            cx.background_executor()
                .spawn(async move { save(&path, outputs, zip, &now, &progress).await })
        };
        cx.spawn(async move |this, cx| {
            let result = writing.await;
            let _ = this.update(cx, |this, cx| {
                let state = match result {
                    Ok(true) => State::Saved(path),
                    Ok(false) => State::Idle,
                    Err(error) => {
                        let path = path.display();
                        State::Failed(format!("Could not save to {path}: {error}.").into())
                    }
                };
                this.set(state, cx);
            });
        })
        .detach();
        cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor()
                    .timer(Duration::from_millis(100))
                    .await;
                let going_on = this.update(cx, |this, cx| {
                    cx.notify();
                    matches!(&this.0, State::Saving { started: at, .. } if *at == started)
                });
                if !going_on.unwrap_or(false) {
                    break;
                }
            }
        })
        .detach();
    }

    #[cfg(test)]
    pub fn saved(&self) -> Option<&Path> {
        match &self.0 {
            State::Saved(path) => Some(path),
            _ => None,
        }
    }
}

impl Render for OutputSaver {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let note = div().flex().items_center().gap_2().pl_2();
        let dismiss = small_button("dismiss-saved", "Dismiss")
            .tab_stop(false)
            .on_click(cx.listener(|this, _, _, cx| this.dismiss(cx)));
        // The bar is narrow, so the rest is in the tooltip.
        let text = |text: SharedString, tooltip: SharedString| {
            div()
                .id("saved-output")
                .max_w(px(320.))
                .truncate()
                .child(text)
                .tooltip(move |window, cx| Tooltip::new(tooltip.clone()).build(window, cx))
        };
        match &self.0 {
            State::Saving { progress, started } if started.elapsed() >= SHORT => {
                let percent = progress.percent.load(Ordering::Relaxed);
                let progress = progress.clone();
                let cancel = small_button("cancel-saving", "Cancel")
                    .tab_stop(false)
                    .on_click(move |_, _, _| progress.cancelled.store(true, Ordering::Relaxed));
                note.child(format!("Saving output: {percent}%"))
                    .child(cancel)
            }
            State::Idle | State::Choosing | State::Saving { .. } => div(),
            State::Saved(path) => {
                let shown = path.clone();
                let show = small_button("show-saved", "Show in folder")
                    .tab_stop(false)
                    .on_click(move |_, _, cx| cx.reveal_path(&shown));
                let place = path.display().to_string();
                note.child(text("Output saved".into(), place.into()))
                    .child(show)
                    .child(dismiss)
            }
            State::Failed(why) => note
                .text_color(cx.theme().danger)
                .child(text(why.clone(), why.clone()))
                .child(dismiss),
        }
    }
}

/// Returns `false` if it was cancelled. Only a complete file gets its name.
async fn save(
    path: &Path,
    outputs: Vec<Output>,
    zip: bool,
    now: &ZonedDateTime,
    progress: &Progress,
) -> io::Result<bool> {
    let folder = path.parent().unwrap_or(Path::new("."));
    // Only this user can read it, because output can hold what others shouldn't see.
    let file = BufWriter::new(tempfile::NamedTempFile::new_in(folder)?);
    let file = match zip {
        true => write_zip(file, outputs, now, progress).await?,
        false => write_text(file, outputs, progress).await?,
    };
    let Some(file) = file else {
        return Ok(false);
    };
    file.into_inner()?.persist(path)?;
    Ok(true)
}

async fn write_text<W: Write>(
    mut file: W,
    outputs: Vec<Output>,
    progress: &Progress,
) -> io::Result<Option<W>> {
    let count = outputs.len();
    for (index, output) in outputs.into_iter().enumerate() {
        if !write_output(&mut file, output.history, index, count, progress).await? {
            return Ok(None);
        }
    }
    Ok(Some(file))
}

async fn write_zip<W: Write + io::Seek>(
    file: W,
    outputs: Vec<Output>,
    now: &ZonedDateTime,
    progress: &Progress,
) -> io::Result<Option<W>> {
    let mut zip = zip::ZipWriter::new(file);
    let time = zip::DateTime::from_date_and_time(
        now.year().try_into().unwrap_or_default(),
        now.month() as u8,
        now.day() as u8,
        now.hour() as u8,
        now.minute() as u8,
        now.second() as u8,
    );
    let options = SimpleFileOptions::default().last_modified_time(time.unwrap_or_default());
    let mut used = HashSet::new();
    let count = outputs.len();
    for (index, output) in outputs.into_iter().enumerate() {
        zip.start_file(unused_name(&output.name, &mut used), options)?;
        if !write_output(&mut zip, output.history, index, count, progress).await? {
            return Ok(None);
        }
    }
    Ok(Some(zip.finish()?))
}

/// Writes the output of one of `count` tabs. Returns `false` if it was cancelled.
async fn write_output(
    file: &mut impl Write,
    mut history: History,
    index: usize,
    count: usize,
    progress: &Progress,
) -> io::Result<bool> {
    while let Some(part) = history.next().await.map_err(io::Error::other)? {
        if progress.cancelled.load(Ordering::Relaxed) {
            return Ok(false);
        }
        file.write_all(part.text.as_bytes())?;
        let percent = 100. * (index as f32 + part.progress) / count as f32;
        progress.percent.store(percent as u32, Ordering::Relaxed);
    }
    Ok(true)
}

/// Adds an ending, and a number if another tab has the name. Windows and macOS see no difference
/// between upper and lower case.
fn unused_name(name: &str, used: &mut HashSet<String>) -> String {
    let mut number = 1;
    loop {
        let name = match number {
            1 => format!("{name}.txt"),
            number => format!("{name} ({number}).txt"),
        };
        if used.insert(name.to_lowercase()) {
            return name;
        }
        number += 1;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn repeated_names_are_numbered() {
        let mut used = HashSet::new();
        let names = ["a", "b", "A", "a"].map(|name| unused_name(name, &mut used));
        assert_eq!(names, ["a.txt", "b.txt", "A (2).txt", "a (3).txt"]);
    }
}
