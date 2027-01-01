//! The files of a device: one folder at a time, and what is being copied.
//!
//! It is in the sidebar beside the terminal, or fills a tab that has no terminal. Nothing is asked
//! of the device before this is drawn for the first time, because an old one may not like it.

use std::collections::HashSet;
use std::future::Future;
use std::ops::Range;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::Arc;
use std::time::{Duration, Instant};

use engine::{
    Access, Existing, FileError, Files, Kind, RemoteItem, RemotePath, Transfer, TransferState,
    shown,
};
use gpui::{
    AnyElement, App, AppContext as _, ClickEvent, Context, Div, Entity, EventEmitter,
    ExternalPaths, FocusHandle, InteractiveElement as _, IntoElement, KeyDownEvent, Modifiers,
    MouseButton, MouseDownEvent, ParentElement as _, PathPromptOptions, Pixels, Render,
    ScrollStrategy, SharedString, StatefulInteractiveElement as _, Styled as _, Subscription, Task,
    UniformListScrollHandle, WeakEntity, Window, div, prelude::FluentBuilder as _, px, relative,
    uniform_list,
};
use gpui_kit::component::{
    ActiveTheme as _, Disableable as _, Icon, IconName, Sizable as _,
    button::{Button, ButtonVariants as _},
    input::{Input, InputEvent, InputState},
    menu::{ContextMenuExt as _, DropdownMenu as _, PopupMenu, PopupMenuItem},
    progress::Progress,
    scroll::ScrollableElement as _,
    tooltip::Tooltip,
};
use jiff::tz::TimeZone;

use crate::connection::typed_path;
use crate::file_list::{Item, items, outcome, size_text, speed, typed_folder};
use crate::panel::small_button;
use crate::preferences::Preferences;
use crate::sidebar::header_button;
use crate::theme::TEXT_SIZE;
use crate::window_state::{self, WindowState};

const ROW_HEIGHT: Pixels = px(20.);
/// Between two drawings of a transfer's progress.
const PROGRESS_PAUSE: Duration = Duration::from_millis(100);
/// How many of the files that failed are named.
const FAILED_SHOWN: usize = 3;

/// Give the keyboard back to the terminal.
pub struct Leave;

impl EventEmitter<Leave> for FileBrowser {}

/// Where the files of copied downloads go, unless the user picks another folder. `None` if the
/// system doesn't say where the user's files are.
pub fn download_folder(cx: &App) -> Option<PathBuf> {
    let chosen = cx.global::<Preferences>().files().download_folder.trim();
    let chosen = match chosen.is_empty() {
        true => PathBuf::from("Downloads"),
        false => typed_path(chosen),
    };
    if chosen.is_absolute() {
        return Some(chosen);
    }
    Some(std::env::home_dir()?.join(chosen))
}

enum State {
    /// There is no connection to ask.
    Closed,
    /// Waits until it is drawn.
    NotAsked,
    Opening(#[allow(dead_code)] Task<()>),
    Ready(Access),
    Failed(FileError),
}

/// A name that is being typed.
struct Naming {
    /// What gets the name. `None` for a new folder.
    entry: Option<Vec<u8>>,
    input: Entity<InputState>,
    _events: Subscription,
}

struct ShownTransfer {
    id: usize,
    transfer: Transfer,
    /// A name or a count, such as "a.txt" or "3 items".
    what: String,
    state: Arc<TransferState>,
    copied: u64,
    copying_since: Option<Instant>,
    is_upload: bool,
    _following: Task<()>,
}

pub struct FileBrowser {
    /// It has a tab for itself, without a terminal.
    fills_tab: bool,
    focus: FocusHandle,
    files: Option<Arc<Files>>,
    state: State,
    /// The one that is shown. It is remembered when the connection is lost.
    folder: Option<RemotePath>,
    path: Entity<InputState>,
    items: Rc<Vec<Item>>,
    /// Places in `items`, without the hidden ones.
    rows: Rc<Vec<usize>>,
    selected: HashSet<Vec<u8>>,
    /// The row that the keyboard is at, and the one that a range starts from.
    cursor: Option<Vec<u8>>,
    anchor: Option<Vec<u8>>,
    listing: Option<Task<()>>,
    /// Such as "Deleting", while the device does it.
    busy: Option<(&'static str, Task<()>)>,
    error: Option<SharedString>,
    naming: Option<Naming>,
    /// Wait for the user to confirm.
    deleting: Vec<RemoteItem>,
    transfers: Vec<ShownTransfer>,
    last_transfer: usize,
    /// A menu was opened on this row. Its tooltip would cover the menu until the mouse is back.
    menu_row: Option<usize>,
    scroll: UniformListScrollHandle,
    _changes: [Subscription; 2],
}

impl FileBrowser {
    /// The section's heading.
    pub const NAME: &str = "Files";

    pub fn new(fills_tab: bool, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let path = cx.new(|cx| InputState::new(window, cx));
        let typed = cx.subscribe_in(&path, window, |this, _, event, window, cx| match event {
            InputEvent::PressEnter { .. } => this.go_to_typed(window, cx),
            InputEvent::Blur => this.show_path(window, cx),
            _ => {}
        });
        let hidden = cx.observe_global::<WindowState>(|this, cx| this.update_rows(cx));
        Self {
            fills_tab,
            focus: cx.focus_handle(),
            files: None,
            state: State::Closed,
            folder: None,
            path,
            items: Rc::default(),
            rows: Rc::default(),
            selected: HashSet::new(),
            cursor: None,
            anchor: None,
            listing: None,
            busy: None,
            error: None,
            naming: None,
            deleting: vec![],
            transfers: vec![],
            last_transfer: 0,
            menu_row: None,
            scroll: UniformListScrollHandle::new(),
            _changes: [typed, hidden],
        }
    }

    /// The files of the connection, which come and go with it.
    pub fn set_files(&mut self, files: Option<Arc<Files>>, cx: &mut Context<Self>) {
        let same = match (&files, &self.files) {
            (Some(new), Some(old)) => Arc::ptr_eq(new, old),
            (None, None) => true,
            _ => false,
        };
        if same {
            return;
        }
        self.state = match files {
            Some(_) => State::NotAsked,
            None => State::Closed,
        };
        self.files = files;
        self.listing = None;
        self.busy = None;
        self.error = None;
        self.naming = None;
        self.deleting.clear();
        self.items = Rc::default();
        self.update_rows(cx);
    }

    pub fn focus(&self, window: &mut Window, cx: &mut App) {
        self.focus.focus(window, cx);
    }

    #[cfg(test)]
    pub fn has_keyboard(&self, window: &Window, cx: &App) -> bool {
        self.focus.contains_focused(window, cx)
    }

    /// Asks the device what it can do.
    fn open(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(files) = &self.files else {
            return;
        };
        let opening = files.open();
        let task = cx.spawn_in(window, async move |this, cx| {
            let access = opening.await;
            // This fails when the tab has closed.
            let _ = this.update_in(cx, |this, window, cx| this.opened(access, window, cx));
        });
        self.state = State::Opening(task);
        cx.notify();
    }

    fn opened(
        &mut self,
        access: Result<Access, FileError>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.state = match access {
            Ok(access) => State::Ready(access),
            Err(error) => State::Failed(error),
        };
        if let State::Ready(Access::Browse { home, .. }) = &self.state {
            let folder = self.folder.clone().unwrap_or_else(|| home.clone());
            self.go_to(folder, None, window, cx);
        }
        cx.notify();
    }

    fn home(&self) -> Option<&RemotePath> {
        match &self.state {
            State::Ready(Access::Browse { home, .. }) => Some(home),
            _ => None,
        }
    }

    /// The folder that is shown, if folders can be.
    fn shown_folder(&self) -> Option<&RemotePath> {
        self.home().and(self.folder.as_ref())
    }

    /// Shows another folder once the device has sent it, and selects what is called `select`.
    fn go_to(
        &mut self,
        folder: RemotePath,
        select: Option<Vec<u8>>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(files) = &self.files else {
            return;
        };
        let listing = files.list(folder.clone());
        self.listing = Some(cx.spawn_in(window, async move |this, cx| {
            let listed = match listing.await {
                // A folder can have many thousands.
                Ok(entries) => {
                    let sorting = async move { items(entries, &TimeZone::system()) };
                    Ok(cx.background_executor().spawn(sorting).await)
                }
                Err(error) => Err(error),
            };
            // This fails when the tab has closed.
            let _ = this.update_in(cx, |this, window, cx| {
                this.listing = None;
                this.listed(folder, listed, select, window, cx);
            });
        }));
        cx.notify();
    }

    fn listed(
        &mut self,
        folder: RemotePath,
        listed: Result<Vec<Item>, FileError>,
        select: Option<Vec<u8>>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        cx.notify();
        let items = match listed {
            Ok(items) => items,
            Err(error) => {
                self.error = Some(format!("Could not open {folder}. {error}").into());
                self.show_path(window, cx);
                // After a reconnect, the folder from before may be gone.
                let lost = self.items.is_empty() && self.home().is_some_and(|home| *home != folder);
                if let Some(home) = self.home().filter(|_| lost).cloned() {
                    self.go_to(home, None, window, cx);
                }
                return;
            }
        };
        let is_other = self.folder.as_ref() != Some(&folder);
        if is_other {
            self.naming = None;
            self.scroll.scroll_to_item(0, ScrollStrategy::Top);
        }
        self.folder = Some(folder);
        self.items = Rc::new(items);
        self.show_path(window, cx);
        self.update_rows(cx);
        if let Some(name) = select {
            self.select_only(name, cx);
        } else if is_other {
            self.selected.clear();
            (self.cursor, self.anchor) = (None, None);
        }
    }

    /// Undoes what was typed over the path.
    fn show_path(&self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(folder) = self.shown_folder() {
            let folder = folder.to_string();
            self.path.update(cx, |path, cx| {
                if *path.value() != *folder {
                    path.set_value(folder, window, cx);
                }
            });
        }
    }

    fn go_to_typed(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let (Some(folder), Some(home)) = (&self.folder, self.home()) else {
            return;
        };
        let typed = typed_folder(&self.path.read(cx).value(), folder, home);
        self.error = None;
        self.focus.focus(window, cx);
        self.go_to(typed, None, window, cx);
    }

    fn go_up(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(folder) = self.shown_folder() else {
            return;
        };
        if let Some(parent) = folder.parent() {
            let from = folder.name().to_vec();
            self.error = None;
            self.go_to(parent, Some(from), window, cx);
        }
    }

    fn refresh(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        match (&self.state, self.shown_folder().cloned()) {
            (_, Some(folder)) => self.go_to(folder, None, window, cx),
            (State::Failed(_), _) => self.open(window, cx),
            _ => {}
        }
    }

    fn update_rows(&mut self, cx: &mut Context<Self>) {
        let hidden = window_state::get(cx).hidden_files;
        let visible = |(_, item): &(usize, &Item)| hidden || !item.entry.name.starts_with(b".");
        let rows = (self.items.iter().enumerate()).filter(visible);
        self.rows = Rc::new(rows.map(|(place, _)| place).collect());
        let (items, rows) = (self.items.clone(), self.rows.clone());
        let names: HashSet<&[u8]> = rows
            .iter()
            .map(|&place| &*items[place].entry.name)
            .collect();
        self.selected.retain(|name| names.contains(&**name));
        cx.notify();
    }

    fn item(&self, row: usize) -> Option<&Item> {
        Some(&self.items[*self.rows.get(row)?])
    }

    fn row_of(&self, name: &[u8]) -> Option<usize> {
        let is_it = |place: &usize| self.items[*place].entry.name == name;
        self.rows.iter().position(is_it)
    }

    fn select_only(&mut self, name: Vec<u8>, cx: &mut Context<Self>) {
        self.selected = HashSet::from([name.clone()]);
        self.anchor = Some(name.clone());
        self.move_cursor(name, cx);
    }

    fn move_cursor(&mut self, name: Vec<u8>, cx: &mut Context<Self>) {
        if let Some(row) = self.row_of(&name) {
            self.scroll.scroll_to_item(row, ScrollStrategy::Nearest);
        }
        self.cursor = Some(name);
        cx.notify();
    }

    /// Selects a row like file managers do: Shift selects a range, and Ctrl or Cmd adds one.
    fn select_row(&mut self, row: usize, held: Modifiers, cx: &mut Context<Self>) {
        let Some(name) = self.item(row).map(|item| item.entry.name.clone()) else {
            return;
        };
        if held.shift {
            let anchor = self.anchor.as_deref().and_then(|name| self.row_of(name));
            let anchor = anchor.unwrap_or(row);
            self.selected = (anchor.min(row)..=anchor.max(row))
                .filter_map(|row| Some(self.item(row)?.entry.name.clone()))
                .collect();
            if self.anchor.is_none() {
                self.anchor = Some(name.clone());
            }
            self.move_cursor(name, cx);
        } else if held.secondary(cx) {
            if !self.selected.remove(&name) {
                self.selected.insert(name.clone());
            }
            self.anchor = Some(name.clone());
            self.move_cursor(name, cx);
        } else {
            self.select_only(name, cx);
        }
    }

    fn select_all(&mut self, cx: &mut Context<Self>) {
        let rows = self.rows.iter();
        self.selected = rows
            .map(|&place| self.items[place].entry.name.clone())
            .collect();
        cx.notify();
    }

    fn cursor_row(&self) -> Option<usize> {
        self.row_of(self.cursor.as_deref()?)
    }

    /// Goes to the next name that starts with what was typed.
    fn jump_to(&mut self, typed: &str, cx: &mut Context<Self>) {
        let typed = typed.to_lowercase();
        let count = self.rows.len();
        let start = self.cursor_row().map_or(0, |row| row + 1);
        let starts = |row: &usize| {
            let item = self.item(*row);
            item.is_some_and(|item| item.name.to_lowercase().starts_with(&typed))
        };
        let found = (start..count).chain(0..start.min(count)).find(starts);
        if let Some(row) = found {
            self.select_row(row, Modifiers::none(), cx);
        }
    }

    /// What is selected, in the order on the screen.
    fn selected_items(&self) -> Vec<RemoteItem> {
        let Some(folder) = self.shown_folder() else {
            return vec![];
        };
        (self.rows.iter().map(|&place| &self.items[place].entry))
            .filter(|entry| self.selected.contains(&entry.name))
            .map(|entry| RemoteItem::new(folder, entry))
            .collect()
    }

    /// Enters a folder, and downloads a file.
    fn open_row(&mut self, row: usize, window: &mut Window, cx: &mut Context<Self>) {
        let (Some(item), Some(folder)) = (self.item(row), self.shown_folder()) else {
            return;
        };
        let item = RemoteItem::new(folder, &item.entry);
        match item.kind {
            Kind::Folder => {
                self.error = None;
                self.go_to(item.path, None, window, cx);
            }
            Kind::File => self.download(vec![item], None, window, cx),
            Kind::Other => {}
        }
    }

    /// Lets the device change something, and then shows the folder again.
    fn change(
        &mut self,
        doing: &'static str,
        work: impl Future<Output = Result<(), FileError>> + 'static,
        select: Option<Vec<u8>>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.error = None;
        let task = cx.spawn_in(window, async move |this, cx| {
            let result = work.await;
            // This fails when the tab has closed.
            let _ = this.update_in(cx, |this, window, cx| {
                this.busy = None;
                let select = select.filter(|_| result.is_ok());
                if let Err(error) = result {
                    this.error = Some(error.to_string().into());
                }
                if let Some(folder) = this.shown_folder().cloned() {
                    this.go_to(folder, select, window, cx);
                }
                cx.notify();
            });
        });
        self.busy = Some((doing, task));
        cx.notify();
    }

    /// The device can change one thing at a time here.
    fn can_change(&self) -> bool {
        self.shown_folder().is_some() && self.busy.is_none()
    }

    /// Lets the user type a name for what is at the cursor, or for a new folder.
    fn name(&mut self, entry: Option<Vec<u8>>, window: &mut Window, cx: &mut Context<Self>) {
        if !self.can_change() {
            return;
        }
        let old = match &entry {
            Some(name) => shown(name),
            None => "New folder".into(),
        };
        let input = cx.new(|cx| InputState::new(window, cx).default_value(old));
        input.update(cx, |input, cx| {
            input.focus(window, cx);
            input.select_all(window, cx);
        });
        let events = cx.subscribe_in(&input, window, |this, _, event, window, cx| match event {
            InputEvent::PressEnter { .. } => {
                this.finish_naming(window, cx);
                this.focus.focus(window, cx);
            }
            InputEvent::Blur => this.finish_naming(window, cx),
            _ => {}
        });
        self.naming = Some(Naming {
            entry,
            input,
            _events: events,
        });
        cx.notify();
    }

    fn finish_naming(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(naming) = self.naming.take() else {
            return;
        };
        cx.notify();
        let name = naming.input.read(cx).value().trim().to_owned();
        let unchanged = (naming.entry.as_ref()).is_some_and(|entry| shown(entry) == name);
        let (Some(files), Some(folder)) = (self.files.clone(), self.shown_folder().cloned()) else {
            return;
        };
        if name.is_empty() || unchanged || !self.can_change() {
            return;
        }
        if name.contains('/') || name == "." || name == ".." {
            self.error = Some(format!("\"{name}\" can't be a name.").into());
            return;
        }
        let (path, select) = (folder.join(&name), Some(name.into_bytes()));
        match naming.entry {
            Some(entry) => {
                let work = files.rename(folder.join(entry), path);
                self.change("Renaming", work, select, window, cx);
            }
            None => {
                let work = files.create_folder(path);
                self.change("Creating the folder", work, select, window, cx);
            }
        }
    }

    fn ask_to_delete(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.can_change() {
            self.deleting = self.selected_items();
            self.focus.focus(window, cx);
            cx.notify();
        }
    }

    fn delete(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let items = std::mem::take(&mut self.deleting);
        let Some(files) = self.files.clone().filter(|_| !items.is_empty()) else {
            return;
        };
        // So that the arrow keys go on from here.
        let after = (items.last())
            .and_then(|last| self.row_of(last.path.name()))
            .and_then(|row| self.item(row + 1))
            .map(|item| item.entry.name.clone());
        self.change("Deleting", files.delete(items), after, window, cx);
    }

    /// Into the download folder, unless there is another one.
    fn download(
        &mut self,
        items: Vec<RemoteItem>,
        to: Option<PathBuf>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(files) = self.files.clone().filter(|_| !items.is_empty()) else {
            return;
        };
        let Some(to) = to.or_else(|| download_folder(cx)) else {
            self.error = Some("There is no home folder. Choose a download folder first.".into());
            cx.notify();
            return;
        };
        let what = match &*items {
            [item] => shown(item.path.name()),
            items => format!("{} items", items.len()),
        };
        let transfer = files.download(items, to);
        self.follow(transfer, what, false, window, cx);
    }

    /// Asks for the folder first.
    fn download_to(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let items = self.selected_items();
        let options = PathPromptOptions {
            files: false,
            directories: true,
            multiple: false,
            prompt: Some("Download".into()),
        };
        self.pick(options, window, cx, move |this, mut paths, window, cx| {
            this.download(items, paths.pop(), window, cx);
        });
    }

    fn pick(
        &mut self,
        options: PathPromptOptions,
        window: &mut Window,
        cx: &mut Context<Self>,
        then: impl FnOnce(&mut Self, Vec<PathBuf>, &mut Window, &mut Context<Self>) + 'static,
    ) {
        let chosen = cx.prompt_for_paths(options);
        cx.spawn_in(window, async move |this, cx| {
            // The outer error means that the window is closing.
            let Ok(chosen) = chosen.await else {
                return;
            };
            // This fails when the tab has closed.
            let _ = this.update_in(cx, |this, window, cx| match chosen {
                Ok(Some(paths)) if !paths.is_empty() => then(this, paths, window, cx),
                Ok(_) => {}
                // Some Linux desktops have none.
                Err(_) => {
                    this.error = Some("No file picker opened.".into());
                    cx.notify();
                }
            });
        })
        .detach();
    }

    /// Asks for the files first.
    fn upload_chosen(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(to) = self.upload_folder(cx) else {
            return;
        };
        let options = PathPromptOptions {
            files: true,
            directories: cx.can_select_mixed_files_and_dirs(),
            multiple: true,
            prompt: Some("Upload".into()),
        };
        self.pick(options, window, cx, move |this, paths, window, cx| {
            this.upload(paths, to, window, cx);
        });
    }

    /// The one that is shown or typed.
    fn upload_folder(&self, cx: &App) -> Option<RemotePath> {
        match &self.state {
            State::Ready(Access::Browse { .. }) => self.folder.clone(),
            State::Ready(Access::TypePath) => {
                Some(RemotePath::from(self.path.read(cx).value().trim()))
            }
            _ => None,
        }
    }

    pub fn upload(
        &mut self,
        paths: Vec<PathBuf>,
        to: RemotePath,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(files) = self.files.clone().filter(|_| !paths.is_empty()) else {
            return;
        };
        let what = match &*paths {
            [path] => (path.file_name()).map_or_else(
                || path.display().to_string(),
                |name| name.to_string_lossy().into_owned(),
            ),
            paths => format!("{} items", paths.len()),
        };
        let transfer = files.upload(paths, to);
        self.follow(transfer, what, true, window, cx);
    }

    /// Shows a transfer until it is dismissed or another one starts.
    fn follow(
        &mut self,
        transfer: Transfer,
        what: String,
        is_upload: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.last_transfer += 1;
        let id = self.last_transfer;
        let mut followed = transfer.clone();
        let following = cx.spawn_in(window, async move |this, cx| {
            loop {
                let ended =
                    this.update_in(cx, |this, window, cx| this.update_transfer(id, window, cx));
                // An error means that the tab has closed.
                if ended.unwrap_or(true) {
                    return;
                }
                followed.changed().await;
                // Every piece that is copied is a change, and nobody can read that fast.
                cx.background_executor().timer(PROGRESS_PAUSE).await;
            }
        });
        let keeps = |old: &ShownTransfer| match &*old.state {
            TransferState::Finished(summary) => !summary.failed.is_empty(),
            _ => true,
        };
        self.transfers.retain(keeps);
        self.transfers.push(ShownTransfer {
            id,
            state: transfer.state(),
            copied: 0,
            copying_since: None,
            transfer,
            what,
            is_upload,
            _following: following,
        });
        cx.notify();
    }

    /// Returns whether it has ended.
    fn update_transfer(&mut self, id: usize, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let Some(shown) = self.transfers.iter_mut().find(|shown| shown.id == id) else {
            return true;
        };
        shown.state = shown.transfer.state();
        shown.copied = shown.transfer.copied();
        if matches!(&*shown.state, TransferState::Copying(_)) {
            shown.copying_since.get_or_insert_with(Instant::now);
        }
        let ended = shown.state.has_ended();
        let is_upload = shown.is_upload;
        if *shown.state == TransferState::Cancelled {
            self.dismiss(id, cx);
        }
        if ended && is_upload && self.shown_folder().is_some() && self.listing.is_none() {
            self.refresh(window, cx);
        }
        cx.notify();
        ended
    }

    fn dismiss(&mut self, id: usize, cx: &mut Context<Self>) {
        self.transfers.retain(|shown| shown.id != id);
        cx.notify();
    }

    fn key_down(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let key = event.keystroke.key.as_str();
        let held = event.keystroke.modifiers;
        if !self.focus.is_focused(window) {
            // In the path or in a name.
            match key {
                // It was handled, and would now replace selected text.
                "enter" => cx.stop_propagation(),
                "escape" => {
                    self.naming = None;
                    self.show_path(window, cx);
                    self.focus.focus(window, cx);
                    cx.notify();
                    cx.stop_propagation();
                }
                _ => {}
            }
            return;
        }
        if !self.deleting.is_empty() {
            match key {
                "escape" => self.deleting.clear(),
                "enter" => self.delete(window, cx),
                _ => return,
            }
            cx.notify();
            cx.stop_propagation();
            return;
        }
        if held.secondary(cx) && key == "a" {
            self.select_all(cx);
            cx.stop_propagation();
            return;
        }
        if held.control || held.alt || held.platform {
            return;
        }
        let last = self.rows.len().saturating_sub(1);
        let cursor = self.cursor_row();
        match key {
            "down" => self.select_row(cursor.map_or(0, |row| (row + 1).min(last)), held, cx),
            "up" => self.select_row(cursor.map_or(0, |row| row.saturating_sub(1)), held, cx),
            "pagedown" => self.select_row((cursor.unwrap_or(0) + 10).min(last), held, cx),
            "pageup" => self.select_row(cursor.unwrap_or(0).saturating_sub(10), held, cx),
            "home" => self.select_row(0, held, cx),
            "end" => self.select_row(last, held, cx),
            "enter" => match &*self.selected_items() {
                [] => {}
                [_] => {
                    if let Some(row) = self.selected.iter().next().and_then(|it| self.row_of(it)) {
                        self.open_row(row, window, cx);
                    }
                }
                items => self.download(items.to_vec(), None, window, cx),
            },
            "backspace" => self.go_up(window, cx),
            "f5" => self.refresh(window, cx),
            "f2" => {
                if let Some(row) = cursor {
                    let entry = self.item(row).map(|item| item.entry.name.clone());
                    self.name(entry, window, cx);
                }
            }
            "delete" => self.ask_to_delete(window, cx),
            "escape" if self.fills_tab => return,
            "escape" => cx.emit(Leave),
            _ => {
                let typed = event.keystroke.key_char.as_deref().unwrap_or_default();
                if typed.trim().is_empty() {
                    return;
                }
                self.jump_to(typed, cx);
            }
        }
        cx.stop_propagation();
    }

    /// For the section's heading, or the bar of a tab.
    pub fn buttons(&self, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let failed = matches!(self.state, State::Failed(FileError::Failed(_)));
        let folder = self.shown_folder();
        let is_top = folder.is_none_or(|folder| folder.parent().is_none());
        let up = header_button("files-up", IconName::ArrowUp, "Up")
            .disabled(is_top)
            .on_click(cx.listener(|this, _, window, cx| this.go_up(window, cx)));
        let refresh = header_button("files-refresh", IconName::RefreshCw, "Refresh")
            .disabled(folder.is_none() && !failed)
            .on_click(cx.listener(|this, _, window, cx| {
                this.error = None;
                this.refresh(window, cx);
            }));
        let this = cx.weak_entity();
        let menu = header_button("files-menu", IconName::Ellipsis, "More")
            .dropdown_menu(move |menu, _, cx| folder_menu(menu, &this, cx));
        vec![
            up.into_any_element(),
            refresh.into_any_element(),
            menu.into_any_element(),
        ]
    }

    fn row(&self, row: usize, cx: &mut Context<Self>) -> Option<AnyElement> {
        let item = self.item(row)?;
        let theme = cx.theme();
        let (quiet, accent) = (theme.muted_foreground, theme.ring);
        let selected = self.selected.contains(&item.entry.name);
        let naming =
            (self.naming.as_ref()).filter(|naming| naming.entry.as_ref() == Some(&item.entry.name));
        let kind = item.entry.kind;
        let is_folder = kind == Kind::Folder;
        let name = match naming {
            Some(naming) => name_input(&naming.input),
            None => div()
                .flex_1()
                .min_w_0()
                .truncate()
                .when(kind == Kind::Other, |name| name.text_color(quiet))
                .child(item.name.clone()),
        };
        let detail = |text: &SharedString| {
            div()
                .flex_none()
                .text_size(px(10.5))
                .text_color(quiet)
                .child(text.clone())
        };
        let modified = (self.fills_tab)
            .then(|| detail(&item.modified).w(px(110.)).text_right())
            .filter(|_| naming.is_none());
        let size = detail(&item.size).when(self.fills_tab, |size| size.w(px(70.)).text_right());
        let element = div()
            .id(("file", row))
            .flex()
            .items_center()
            .gap_1p5()
            .h(ROW_HEIGHT)
            .w_full()
            .pl_2()
            .pr_3()
            .when(selected, |element| element.bg(accent.opacity(0.2)))
            .when(!selected, |element| {
                element.hover(|style| style.bg(gpui::white().opacity(0.05)))
            })
            .child(kind_icon(kind, cx))
            .child(name);
        if naming.is_some() {
            return Some(element.into_any_element());
        }
        let details = item.details.clone();
        let target = (is_folder).then(|| item.entry.name.clone());
        let pressed = item.entry.name.clone();
        let this = cx.weak_entity();
        let element = element
            .child(size)
            .children(modified)
            .when(self.menu_row != Some(row), |element| {
                element.tooltip(move |window, cx| Tooltip::new(details.clone()).build(window, cx))
            })
            .on_hover(cx.listener(move |this, hovered: &bool, _, cx| {
                if *hovered && this.menu_row.take().is_some() {
                    cx.notify();
                }
            }))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, event: &MouseDownEvent, _, cx| {
                    this.select_row(row, event.modifiers, cx);
                }),
            )
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(move |this, _, _, cx| {
                    this.menu_row = Some(row);
                    cx.notify();
                    // The menu is for everything that is selected, if this is a part of it.
                    if !this.selected.contains(&pressed) {
                        this.select_row(row, Modifiers::none(), cx);
                    }
                }),
            )
            .on_click(cx.listener(move |this, event: &ClickEvent, window, cx| {
                if event.click_count() == 2 {
                    this.open_row(row, window, cx);
                }
            }))
            .when_some(target, |element, target| {
                element
                    .drag_over::<ExternalPaths>(move |style, _, _, _| style.bg(accent.opacity(0.3)))
                    .on_drop(cx.listener(move |this, paths: &ExternalPaths, window, cx| {
                        cx.stop_propagation();
                        if let Some(folder) = this.shown_folder() {
                            let to = folder.join(&target);
                            this.upload(paths.paths().to_vec(), to, window, cx);
                        }
                    }))
            })
            .context_menu(move |menu, _, cx| row_menu(menu, &this, cx));
        Some(element.into_any_element())
    }

    fn rows(&mut self, range: Range<usize>, cx: &mut Context<Self>) -> Vec<AnyElement> {
        range.filter_map(|row| self.row(row, cx)).collect()
    }

    /// The folder, and what is below it.
    fn list(&self, cx: &mut Context<Self>) -> AnyElement {
        let list = uniform_list(
            "files",
            self.rows.len(),
            cx.processor(|this, range, _, cx| this.rows(range, cx)),
        )
        .size_full()
        .track_scroll(&self.scroll);
        let message = match (self.folder.is_some(), self.rows.is_empty()) {
            (false, _) => Some("Reading the folder".to_owned()),
            (true, true) if self.listing.is_some() => None,
            (true, true) => Some(match self.items.len() {
                0 => "This folder is empty.".into(),
                1 => "This folder has one hidden file.".into(),
                count => format!("This folder has {count} hidden files."),
            }),
            (true, false) => None,
        };
        let accent = cx.theme().ring;
        let new_folder = (self.naming.as_ref())
            .filter(|naming| naming.entry.is_none())
            .map(|naming| {
                div()
                    .flex()
                    .flex_none()
                    .items_center()
                    .gap_1p5()
                    .h(ROW_HEIGHT)
                    .pl_2()
                    .pr_3()
                    .child(kind_icon(Kind::Folder, cx))
                    .child(name_input(&naming.input))
            });
        let this = cx.weak_entity();
        div()
            .flex_1()
            .min_h_0()
            .flex()
            .flex_col()
            .children(new_folder)
            .child(
                div()
                    .id("file-list")
                    .relative()
                    .flex_1()
                    .min_h_0()
                    .drag_over::<ExternalPaths>(move |style, _, _, _| {
                        style.bg(accent.opacity(0.07))
                    })
                    .on_drop(cx.listener(|this, paths: &ExternalPaths, window, cx| {
                        if let Some(folder) = this.shown_folder().cloned() {
                            this.upload(paths.paths().to_vec(), folder, window, cx);
                        }
                    }))
                    .children(message.map(|message| quiet(message, cx)))
                    .child(list)
                    .vertical_scrollbar(&self.scroll)
                    .when(self.rows.is_empty(), |list| {
                        list.child(
                            div()
                                .id("empty-folder")
                                .absolute()
                                .size_full()
                                .top_0()
                                .left_0()
                                .context_menu(move |menu, _, cx| folder_menu(menu, &this, cx)),
                        )
                    }),
            )
            .into_any_element()
    }

    /// For a device whose folders can't be listed.
    fn by_path(&self, cx: &mut Context<Self>) -> AnyElement {
        let empty = self.path.read(cx).value().trim().is_empty();
        let download = small_button("download-path", "Download")
            .disabled(empty)
            .on_click(cx.listener(|this, _, window, cx| {
                let path = RemotePath::from(this.path.read(cx).value().trim());
                this.download(vec![RemoteItem::file(path)], None, window, cx);
            }));
        let upload = small_button("upload-path", "Upload here")
            .on_click(cx.listener(|this, _, window, cx| this.upload_chosen(window, cx)));
        let accent = cx.theme().ring;
        div()
            .id("files-by-path")
            .flex_1()
            .min_h_0()
            .flex()
            .flex_col()
            .gap_2()
            .drag_over::<ExternalPaths>(move |style, _, _, _| style.bg(accent.opacity(0.07)))
            .on_drop(cx.listener(|this, paths: &ExternalPaths, window, cx| {
                if let Some(to) = this.upload_folder(cx) {
                    this.upload(paths.paths().to_vec(), to, window, cx);
                }
            }))
            .child(
                div()
                    .flex()
                    .gap_2()
                    .px_2()
                    .pt_1()
                    .child(download)
                    .child(upload),
            )
            .child(quiet(
                "This device can't list its files. Type the path of a file to download, or of the \
                 folder to upload to. Files with the same name are replaced.",
                cx,
            ))
            .into_any_element()
    }

    fn confirmation(&self, cx: &mut Context<Self>) -> Option<impl IntoElement + use<>> {
        let what = match &*self.deleting {
            [] => return None,
            [item] => {
                let name = shown(item.path.name());
                match (item.kind, item.link) {
                    (_, true) => format!("Delete the link \"{name}\"?"),
                    (Kind::Folder, _) => {
                        format!("Delete the folder \"{name}\" and everything in it?")
                    }
                    _ => format!("Delete \"{name}\"?"),
                }
            }
            items => {
                let folders = items.iter().filter(|item| item.kind == Kind::Folder);
                match folders.count() {
                    0 => format!("Delete {} files?", items.len()),
                    _ => format!("Delete {} items, with everything in them?", items.len()),
                }
            }
        };
        let delete = small_button("delete-files", "Delete")
            .danger()
            .on_click(cx.listener(|this, _, window, cx| this.delete(window, cx)));
        let cancel =
            small_button("keep-files", "Cancel").on_click(cx.listener(|this, _, _, cx| {
                this.deleting.clear();
                cx.notify();
            }));
        Some(
            strip(cx)
                .gap_2()
                .child(what)
                .child(
                    div()
                        .text_color(cx.theme().muted_foreground)
                        .child("The device can't bring this back."),
                )
                .child(div().flex().gap_2().child(delete).child(cancel)),
        )
    }

    fn problem(&self, cx: &mut Context<Self>) -> Option<impl IntoElement + use<>> {
        let error = self.error.clone()?;
        let text = div().flex_1().min_w_0().text_color(cx.theme().danger);
        let dismiss = close_button("dismiss-file-error", "Dismiss").on_click(cx.listener(
            |this, _, _, cx| {
                this.error = None;
                cx.notify();
            },
        ));
        Some(
            div()
                .flex_none()
                .flex()
                .gap_1()
                .pl_2()
                .pr_1()
                .pb_1()
                .child(text.child(error))
                .child(dismiss),
        )
    }

    fn transfers(&self, cx: &mut Context<Self>) -> Option<impl IntoElement + use<>> {
        if self.transfers.is_empty() {
            return None;
        }
        let transfers: Vec<_> = (self.transfers.iter())
            .map(|shown| self.transfer(shown, cx).into_any_element())
            .collect();
        Some(
            div()
                .id("transfers")
                .flex_none()
                .max_h(relative(0.6))
                .overflow_y_scroll()
                .children(transfers),
        )
    }

    fn transfer(&self, shown: &ShownTransfer, cx: &mut Context<Self>) -> Div {
        let theme = cx.theme();
        let (muted, danger) = (theme.muted_foreground, theme.danger);
        let id = shown.id;
        let title = match shown.is_upload {
            true => format!("Uploading {}", shown.what),
            false => format!("Downloading {}", shown.what),
        };
        let button = |name: &'static str, label: &'static str| {
            Button::new((name, id))
                .label(label)
                .xsmall()
                .h(px(22.))
                .px_2()
        };
        let cancel = {
            let transfer = shown.transfer.clone();
            button("cancel-transfer", "Cancel").on_click(move |_, _, _| transfer.cancel())
        };
        let dismiss = close_button(("dismiss-transfer", id), "Dismiss")
            .on_click(cx.listener(move |this, _, _, cx| this.dismiss(id, cx)));
        // What happened, with one thing to do about it.
        let heading = |text: String, action: Option<Button>, close: Button| {
            let text = div().flex_1().min_w_0().child(text);
            let row = div().flex().items_center().gap_1();
            row.child(text).children(action).child(close)
        };
        match &*shown.state {
            TransferState::Waiting | TransferState::Listing => {
                let waits = *shown.state == TransferState::Waiting;
                let doing = if waits {
                    "Waiting"
                } else {
                    "Looking at the files"
                };
                strip(cx)
                    .child(heading(title.clone(), None, cancel))
                    .child(div().text_color(muted).child(doing))
            }
            TransferState::Asking {
                existing,
                files,
                example,
            } => {
                let text = match (existing, files) {
                    (1, _) => format!("\"{example}\" is there already."),
                    (existing, files) if existing == files => {
                        format!("All {files} files are there already, such as \"{example}\".")
                    }
                    _ => format!(
                        "{existing} of {files} files are there already, such as \"{example}\"."
                    ),
                };
                let answer = |name, label, answer| {
                    let transfer = shown.transfer.clone();
                    button(name, label).on_click(move |_, _, _| transfer.answer(answer))
                };
                strip(cx).gap_2().child(text).child(
                    div()
                        .flex()
                        .flex_wrap()
                        .gap_2()
                        .child(answer("replace", "Replace", Existing::Replace))
                        .child(answer("skip", "Skip", Existing::Skip))
                        .child(cancel),
                )
            }
            TransferState::Copying(progress) => {
                let share = match progress.bytes {
                    0 => 0.,
                    bytes => shown.copied as f32 / bytes as f32 * 100.,
                };
                let amount = match progress.bytes {
                    0 => size_text(shown.copied),
                    bytes => format!("{} of {}", size_text(shown.copied), size_text(bytes)),
                };
                let speed = (shown.copying_since)
                    .and_then(|since| speed(shown.copied, since.elapsed()))
                    .map_or_else(String::new, |speed| format!(", {speed}"));
                let files = match progress.files {
                    1 => String::new(),
                    files => format!("File {} of {files}, ", progress.done + 1),
                };
                let name = (progress.files > 1).then(|| {
                    div()
                        .truncate()
                        .text_color(muted)
                        .child(progress.name.clone())
                });
                let bar = Progress::new(("transfer", id))
                    .h(px(4.))
                    .value(share)
                    .color(theme.ring)
                    .loading(progress.bytes == 0)
                    .accessibility_label(title.clone());
                strip(cx)
                    .child(heading(title.clone(), None, cancel))
                    .children(name)
                    .child(bar)
                    .child(
                        div()
                            .text_color(muted)
                            .child(format!("{files}{amount}{speed}")),
                    )
            }
            TransferState::Finished(summary) => {
                let show = (summary.first.clone()).map(|first| {
                    button("show-files", "Show").on_click(move |_, _, cx| cx.reveal_path(&first))
                });
                let failed = summary
                    .failed
                    .iter()
                    .take(FAILED_SHOWN)
                    .map(|(name, error)| {
                        div().text_color(danger).child(format!("{name}: {error}"))
                    });
                let more = summary.failed.len().saturating_sub(FAILED_SHOWN);
                let more = (more > 0).then(|| format!("And {more} more."));
                strip(cx)
                    .child(heading(
                        outcome(summary, &shown.what, shown.is_upload),
                        show,
                        dismiss,
                    ))
                    .children(failed)
                    .children(more)
            }
            TransferState::Failed(error) => strip(cx)
                .child(heading(title.clone(), None, dismiss))
                .child(div().text_color(danger).child(error.to_string())),
            // It is gone at once.
            TransferState::Cancelled => div(),
        }
    }

    /// Instead of the list.
    fn message(&self) -> Option<String> {
        match &self.state {
            State::Closed => Some("Not connected.".into()),
            State::NotAsked | State::Opening(_) => Some("Asking the device".into()),
            State::Failed(error) => Some(error.to_string()),
            State::Ready(_) => None,
        }
    }
}

fn kind_icon(kind: Kind, cx: &App) -> Icon {
    let theme = cx.theme();
    let (icon, color) = match kind {
        Kind::Folder => (IconName::Folder, theme.ring),
        Kind::File => (IconName::File, theme.muted_foreground),
        Kind::Other => (IconName::File, theme.muted_foreground.opacity(0.5)),
    };
    Icon::new(icon).size(px(12.)).flex_none().text_color(color)
}

fn name_input(input: &Entity<InputState>) -> Div {
    div().flex_1().min_w_0().child(
        Input::new(input)
            .xsmall()
            .h(px(18.))
            .px_0p5()
            .text_size(TEXT_SIZE)
            .aria_label("Name"),
    )
}

pub fn quiet(text: impl Into<SharedString>, cx: &App) -> Div {
    let color = cx.theme().muted_foreground;
    div().px_2().py_1().text_color(color).child(text.into())
}

/// Something at the bottom that is about the files.
fn strip(cx: &App) -> Div {
    div()
        .flex_none()
        .flex()
        .flex_col()
        .gap_1()
        .p_2()
        .border_t_1()
        .border_color(cx.theme().border)
}

fn close_button(id: impl Into<gpui::ElementId>, name: &'static str) -> Button {
    Button::new(id)
        .icon(Icon::new(IconName::Close).size(px(12.)))
        .ghost()
        .size(px(18.))
        .tab_stop(false)
        .accessibility_label(name)
}

type Act = fn(&mut FileBrowser, &mut Window, &mut Context<FileBrowser>);

fn menu_item(label: &'static str, browser: &WeakEntity<FileBrowser>, act: Act) -> PopupMenuItem {
    let browser = browser.clone();
    PopupMenuItem::new(label).on_click(move |_, window, cx| {
        let browser = browser.clone();
        // After the menu has closed, which gives the keyboard back to where it was.
        window.defer(cx, move |window, cx| {
            // This fails when the tab is closing.
            let _ = browser.update(cx, |browser, cx| act(browser, window, cx));
        });
    })
}

/// What can be done with the folder that is shown.
fn folder_menu(menu: PopupMenu, browser: &WeakEntity<FileBrowser>, cx: &App) -> PopupMenu {
    let Some(this) = browser.upgrade() else {
        return menu;
    };
    let this = this.read(cx);
    let (can_change, can_upload) = (this.can_change(), this.upload_folder(cx).is_some());
    let hidden = window_state::get(cx).hidden_files;
    let item = |label, act| menu_item(label, browser, act);
    menu.item(
        item("Upload", |this, window, cx| this.upload_chosen(window, cx)).disabled(!can_upload),
    )
    .item(item("New folder", |this, window, cx| this.name(None, window, cx)).disabled(!can_change))
    .separator()
    .item(
        PopupMenuItem::new("Show hidden files")
            .checked(hidden)
            .on_click(move |_, _, cx| {
                window_state::change(|state| state.hidden_files = !hidden, cx);
            }),
    )
    .item(PopupMenuItem::new("Open download folder").on_click(|_, _, cx| open_download_folder(cx)))
}

/// What can be done with everything that is selected.
fn row_menu(menu: PopupMenu, browser: &WeakEntity<FileBrowser>, cx: &App) -> PopupMenu {
    let Some(this) = browser.upgrade() else {
        return menu;
    };
    let this = this.read(cx);
    let items = this.selected_items();
    let can_change = this.can_change();
    let item = |label, act| menu_item(label, browser, act);
    let is_folder = matches!(&*items, [item] if item.kind == Kind::Folder);
    let menu = menu.when(is_folder, |menu| {
        menu.item(item("Open", |this, window, cx| {
            if let Some(row) = this.cursor_row() {
                this.open_row(row, window, cx);
            }
        }))
    });
    menu.item(item("Download", |this, window, cx| {
        this.download(this.selected_items(), None, window, cx);
    }))
    .item(item("Download to", |this, window, cx| {
        this.download_to(window, cx);
    }))
    .separator()
    .item(item("Upload", |this, window, cx| {
        this.upload_chosen(window, cx)
    }))
    .item(item("New folder", |this, window, cx| this.name(None, window, cx)).disabled(!can_change))
    .separator()
    .item(item("Copy path", |this, _, cx| this.copy_paths(cx)))
    .item(
        item("Rename", |this, window, cx| {
            let entry = this.cursor.clone();
            this.name(entry, window, cx);
        })
        .disabled(!can_change || items.len() != 1),
    )
    .item(item("Delete", |this, window, cx| this.ask_to_delete(window, cx)).disabled(!can_change))
}

impl FileBrowser {
    fn copy_paths(&self, cx: &mut Context<Self>) {
        let items = self.selected_items();
        let paths: Vec<_> = items.iter().map(|item| item.path.to_string()).collect();
        cx.write_to_clipboard(gpui::ClipboardItem::new_string(paths.join("\n")));
    }
}

/// Shows it in the system's file manager, and creates it first if needed.
pub fn open_download_folder(cx: &mut App) {
    let Some(folder) = download_folder(cx) else {
        return;
    };
    crate::session_log::open(folder, cx);
}

impl Render for FileBrowser {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if matches!(self.state, State::NotAsked) {
            self.open(window, cx);
        }
        let can_type = matches!(self.state, State::Ready(_));
        let path = can_type.then(|| {
            Input::new(&self.path)
                .xsmall()
                .h(px(20.))
                .text_size(TEXT_SIZE)
                .aria_label("Path")
        });
        let body = match (&self.state, self.message()) {
            (_, Some(message)) => div()
                .flex_1()
                .min_h_0()
                .child(quiet(message, cx))
                .into_any_element(),
            (State::Ready(Access::TypePath), _) => self.by_path(cx),
            _ => self.list(cx),
        };
        let buttons = self.fills_tab.then(|| self.buttons(cx));
        let busy = (self.busy.as_ref()).map(|(doing, _)| quiet(*doing, cx).flex_none());
        div()
            .id("file-browser")
            .track_focus(&self.focus)
            .size_full()
            .flex()
            .flex_col()
            .text_size(TEXT_SIZE)
            .text_color(cx.theme().foreground)
            .on_key_down(cx.listener(Self::key_down))
            .child(
                div()
                    .flex()
                    .flex_none()
                    .items_center()
                    .gap_1()
                    .px_2()
                    .pb_1()
                    .when(self.fills_tab, |row| row.pt_1())
                    .children(buttons.into_iter().flatten())
                    .children(path.map(|path| div().flex_1().min_w_0().child(path))),
            )
            .children(self.problem(cx))
            .child(body)
            .children(busy)
            .children(self.confirmation(cx))
            .children(self.transfers(cx))
    }
}

/// The section for a tab that has no files to show.
pub struct NoFiles {
    pub why: &'static str,
}

impl Render for NoFiles {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        quiet(self.why, cx)
    }
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::path::Path;

    use engine::{KnownHosts, Ssh, SshSettings, Summary, TerminalName};
    use gpui::{FileDropEvent, TestAppContext, VisualTestContext, point};
    use tempfile::TempDir;

    use super::*;
    use crate::connection::Connection;
    use crate::file_server::{FileSupport, Flash, SftpFolder};
    use crate::sidebar;
    use crate::ssh_server::{self, Running};
    use crate::workspace::{Workspace, tests::open_window};

    /// A window with a tab to a device.
    struct Setup<'a> {
        device: TempDir,
        computer: TempDir,
        _workspace: Entity<Workspace>,
        browser: Entity<FileBrowser>,
        cx: &'a mut VisualTestContext,
        _server: (tokio::runtime::Runtime, Running),
    }

    fn setup<'a>(
        support: impl FnOnce(&Path) -> FileSupport,
        files_only: bool,
        cx: &'a mut TestAppContext,
    ) -> Setup<'a> {
        let (device, computer) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        fs::create_dir_all(device.path().join("home/logs")).unwrap();
        for (name, text) in [("a.txt", "one"), ("b.txt", "two"), (".hidden", "")] {
            fs::write(device.path().join("home").join(name), text).unwrap();
        }
        fs::write(device.path().join("home/logs/old.log"), "old").unwrap();
        let runtime = tokio::runtime::Runtime::new().unwrap();
        let server = ssh_server::Device {
            no_login: true,
            files: support(device.path()),
            ..ssh_server::Device::default()
        };
        let key = server.keys[0].public_key().to_openssh().unwrap();
        let running = runtime.block_on(server.start());
        let ours = computer.path().join("known_hosts");
        let port = running.address.port();
        fs::write(&ours, format!("[127.0.0.1]:{port} {key}\n")).unwrap();
        let ssh = Ssh {
            address: format!("admin@{}", running.address).parse().unwrap(),
            known_hosts: KnownHosts {
                ours,
                openssh: None,
            },
            settings: SshSettings::default(),
            agents: vec![],
            terminal: TerminalName::default(),
            files_only,
            jump: None,
        };
        let (workspace, cx) = open_window(cx);
        let downloads = computer
            .path()
            .join("downloads")
            .to_str()
            .unwrap()
            .to_owned();
        cx.update(|_, cx| {
            let set = move |settings: &mut settings::Settings| {
                settings.files.download_folder = downloads.clone();
            };
            crate::preferences::change(set, cx);
        });
        let browser = workspace.update_in(cx, |workspace, window, cx| {
            let connection = Connection::Ssh(ssh, None);
            workspace.open(connection, None, window, cx).unwrap();
            let view = workspace.active_view().unwrap().read(cx);
            view.files().unwrap().clone()
        });
        Setup {
            device,
            computer,
            _workspace: workspace,
            browser,
            cx,
            _server: (runtime, running),
        }
    }

    fn sftp(folder: &Path) -> FileSupport {
        FileSupport::Sftp(SftpFolder {
            folder: folder.into(),
            ..SftpFolder::default()
        })
    }

    impl Setup<'_> {
        /// The connection runs on its own threads, in real time.
        fn wait(&mut self, what: &str, done: impl Fn(&FileBrowser) -> bool) {
            let started = Instant::now();
            loop {
                self.cx.executor().advance_clock(PROGRESS_PAUSE);
                self.cx.run_until_parked();
                if self.browser.read_with(self.cx, |browser, _| done(browser)) {
                    return;
                }
                assert!(started.elapsed() < Duration::from_secs(20), "{what}");
                std::thread::sleep(Duration::from_millis(5));
            }
        }

        fn wait_for_names(&mut self, expected: &[&str]) {
            let what = format!("no {expected:?}");
            self.wait(&what, |browser| names(browser) == expected);
        }

        fn open_section(&mut self) {
            self.cx
                .update(|_, cx| sidebar::set_open(FileBrowser::NAME, true, cx));
            self.cx.run_until_parked();
        }

        fn focus(&mut self) {
            let browser = self.browser.clone();
            self.cx
                .update(|window, cx| browser.update(cx, |browser, cx| browser.focus(window, cx)));
        }
    }

    fn names(browser: &FileBrowser) -> Vec<&str> {
        let names = (0..browser.rows.len()).filter_map(|row| browser.item(row));
        names.map(|item| &*item.name).collect()
    }

    fn outcome_of(browser: &FileBrowser) -> Option<&Summary> {
        match &*browser.transfers.last()?.state {
            TransferState::Finished(summary) => Some(summary),
            _ => None,
        }
    }

    #[gpui::test]
    fn nothing_is_asked_until_the_section_is_open(cx: &mut TestAppContext) {
        let mut setup = setup(sftp, false, cx);
        setup.wait("no connection", |browser| browser.files.is_some());
        setup.cx.run_until_parked();
        assert!(setup.browser.read_with(setup.cx, |browser, _| {
            matches!(browser.state, State::NotAsked)
        }));
        setup.open_section();
        setup.wait_for_names(&["logs", "a.txt", "b.txt"]);
        setup.cx.update(|_, cx| {
            window_state::change(|state| state.hidden_files = true, cx);
        });
        setup.wait_for_names(&["logs", ".hidden", "a.txt", "b.txt"]);
    }

    #[gpui::test]
    fn files_are_managed_by_keyboard(cx: &mut TestAppContext) {
        let mut setup = setup(sftp, false, cx);
        setup.open_section();
        setup.wait_for_names(&["logs", "a.txt", "b.txt"]);
        setup.focus();

        // Into a folder and back, with the folder selected again.
        setup.cx.simulate_keystrokes("down enter");
        setup.wait_for_names(&["old.log"]);
        setup.cx.simulate_keystrokes("backspace");
        setup.wait_for_names(&["logs", "a.txt", "b.txt"]);
        setup.wait("nothing selected", |browser| {
            browser.cursor_row() == Some(0)
        });

        setup.cx.simulate_keystrokes("down f2");
        setup.cx.simulate_input("c.txt");
        setup.cx.simulate_keystrokes("enter");
        setup.wait_for_names(&["logs", "b.txt", "c.txt"]);

        // Deleting asks, and Escape changes nothing.
        setup.cx.simulate_keystrokes("b delete escape");
        assert!(setup.device.path().join("home/b.txt").exists());
        setup.cx.simulate_keystrokes("shift-down delete enter");
        setup.wait_for_names(&["logs"]);
        assert!(!setup.device.path().join("home/b.txt").exists());

        // The path can be typed over, and a wrong one changes nothing.
        let path = setup
            .browser
            .read_with(setup.cx, |browser, _| browser.path.clone());
        for (typed, names) in [("nowhere", &["logs"]), ("logs", &["old.log"])] {
            setup.cx.update(|window, cx| {
                path.update(cx, |path, cx| {
                    path.focus(window, cx);
                    path.select_all(window, cx);
                });
            });
            setup.cx.simulate_input(typed);
            setup.cx.simulate_keystrokes("enter");
            setup.wait("still listing", |browser| browser.listing.is_none());
            setup.wait_for_names(names);
        }

        // Escape goes back to the terminal.
        setup.cx.simulate_keystrokes("escape");
        let browser = setup.browser.clone();
        setup.cx.update(|window, cx| {
            assert!(!browser.read(cx).has_keyboard(window, cx));
        });
    }

    #[gpui::test]
    fn files_are_downloaded_and_dropped_files_uploaded(cx: &mut TestAppContext) {
        let mut setup = setup(sftp, true, cx);
        setup.wait_for_names(&["logs", "a.txt", "b.txt"]);
        // It has the tab, and so the keyboard.
        setup.cx.simulate_keystrokes("a enter");
        setup.wait("no download", |browser| outcome_of(browser).is_some());
        let downloaded = setup.computer.path().join("downloads/a.txt");
        assert_eq!(fs::read_to_string(&downloaded).unwrap(), "one");

        // The second time it asks.
        fs::write(&downloaded, "mine").unwrap();
        setup.cx.simulate_keystrokes("enter");
        setup.wait("no question", |browser| {
            let last = browser.transfers.last();
            last.is_some_and(|last| matches!(&*last.state, TransferState::Asking { .. }))
        });
        setup.browser.read_with(setup.cx, |browser, _| {
            let last = browser.transfers.last().unwrap();
            last.transfer.answer(Existing::Skip);
        });
        setup.wait("no end", |browser| {
            outcome_of(browser).is_some_and(|summary| summary.skipped == 1)
        });
        assert_eq!(fs::read_to_string(&downloaded).unwrap(), "mine");

        // On the free space below the rows, and then on the folder in the first row.
        let size = setup.cx.update(|window, _| window.viewport_size());
        let dropped = setup.computer.path().join("new.cfg");
        fs::write(&dropped, "new").unwrap();
        let free = point(size.width - px(200.), size.height / 2.);
        let row = setup.browser.read_with(setup.cx, |browser, _| {
            browser.scroll.0.borrow().base_handle.bounds().origin
        });
        for (place, target) in [
            (free, "home/new.cfg"),
            (row + point(px(60.), px(10.)), "home/logs/new.cfg"),
        ] {
            let paths = ExternalPaths([dropped.clone()].into_iter().collect());
            setup.cx.simulate_event(FileDropEvent::Entered {
                position: place,
                paths,
            });
            setup
                .cx
                .simulate_event(FileDropEvent::Pending { position: place });
            setup
                .cx
                .simulate_event(FileDropEvent::Submit { position: place });
            let target = setup.device.path().join(target);
            setup.wait("no upload", |_| target.exists());
            setup.wait("no end", |browser| outcome_of(browser).is_some());
            assert_eq!(fs::read_to_string(&target).unwrap(), "new");
            // What was uploaded shows up by itself.
            setup.wait_for_names(&["logs", "a.txt", "b.txt", "new.cfg"]);
        }
    }

    #[gpui::test]
    fn without_a_listing_paths_are_typed(cx: &mut TestAppContext) {
        let flash = Flash::default();
        flash
            .lock()
            .unwrap()
            .insert("flash:/a.cfg".into(), b"config".into());
        let mut setup = setup(|_| FileSupport::OnlyScp(flash), true, cx);
        setup.wait("no answer", |browser| {
            matches!(browser.state, State::Ready(Access::TypePath))
        });
        let browser = setup.browser.clone();
        setup.cx.update(|window, cx| {
            browser.update(cx, |browser, cx| {
                let file = RemoteItem::file("flash:/a.cfg".into());
                browser.download(vec![file], None, window, cx);
            });
        });
        setup.wait("no download", |browser| outcome_of(browser).is_some());
        let downloaded = setup.computer.path().join("downloads/a.cfg");
        assert_eq!(fs::read_to_string(downloaded).unwrap(), "config");
    }

    #[gpui::test]
    fn a_device_without_files_says_so(cx: &mut TestAppContext) {
        let mut setup = setup(|_| FileSupport::None, true, cx);
        setup.wait("no answer", |browser| {
            matches!(browser.state, State::Failed(FileError::Unsupported))
        });
    }
}
