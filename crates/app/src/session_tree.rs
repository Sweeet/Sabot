//! The saved sessions in the sidebar: a filter and a tree of folders.

use std::collections::HashSet;
use std::ops::Range;
use std::path::PathBuf;
use std::rc::Rc;

use gpui::{
    Anchor, AnyElement, AppContext as _, ClickEvent, Context, Entity, EventEmitter, ExternalPaths,
    FocusHandle, InteractiveElement as _, IntoElement, KeyDownEvent, MouseButton, MouseDownEvent,
    ParentElement as _, PathPromptOptions, Pixels, Render, ScrollStrategy, SharedString,
    StatefulInteractiveElement as _, Styled as _, Subscription, UniformListScrollHandle,
    WeakEntity, Window, div, prelude::FluentBuilder as _, px, uniform_list,
};
use gpui_kit::component::{
    ActiveTheme as _, Icon, IconName, Sizable as _,
    button::ButtonVariants as _,
    input::{Input, InputEvent, InputState, MoveDown, MoveUp},
    menu::{ContextMenuExt as _, DropdownMenu as _, PopupMenu, PopupMenuItem},
    scroll::ScrollableElement as _,
    tooltip::Tooltip,
};
use settings::{Folder, SavedSession, Sessions, Template, new_id};

use crate::form_values::Editing;
use crate::logins::Logins;
use crate::mark;
use crate::panel::small_button;
use crate::saved::{self, Saved};
use crate::sidebar::header_button;
use crate::theme::TEXT_SIZE;
use crate::tree::{Kind, Row, Tree};
use crate::window_state;

const ROW_HEIGHT: Pixels = px(20.);
const INDENT: f32 = 11.;

pub enum TreeEvent {
    /// Connect to the session with this ID.
    Open(SharedString),
    /// Show the editor.
    Edit(Editing),
    /// Show what is in a file. It goes into the folder, if there is one.
    Import {
        file: PathBuf,
        folder: Option<SharedString>,
    },
    /// Show Quick Connect with these settings, which aren't saved as a template.
    ConnectLike(Box<Template>),
    /// Give the keyboard back to the terminal.
    Leave,
}

impl EventEmitter<TreeEvent> for SessionTree {}

pub struct SessionTree {
    /// Has the keyboard while the tree is in use and no text is typed.
    focus: FocusHandle,
    tree: Tree,
    open: HashSet<SharedString>,
    rows: Rc<Vec<Row>>,
    filter: Entity<InputState>,
    /// What the rows were filtered by.
    filtered: SharedString,
    /// The row that the keys work on.
    selected: Option<SharedString>,
    /// All rows that are selected, with that one.
    selection: HashSet<SharedString>,
    /// Where a range that is made with Shift starts.
    anchor: Option<SharedString>,
    /// The folder or session whose name is being typed.
    renaming: Option<(SharedString, Entity<InputState>, Subscription)>,
    /// The row whose menu was opened last, until the mouse comes back to it. Its tooltip would cover
    /// the menu.
    menu_row: Option<SharedString>,
    /// Waits for the user to confirm. Empty while nothing is deleted.
    deleting: Vec<Row>,
    /// A session's copy, while the user is asked whether it keeps the saved login.
    copied: Option<Template>,
    scroll: UniformListScrollHandle,
    _changes: [Subscription; 2],
}

/// One or more rows on their way to another folder.
#[derive(Clone)]
struct DraggedRow {
    ids: Vec<SharedString>,
    name: SharedString,
}

impl Render for DraggedRow {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .px_2()
            .py_0p5()
            .text_size(TEXT_SIZE)
            .text_color(cx.theme().foreground)
            .bg(cx.theme().popover)
            .border_1()
            .border_color(cx.theme().window_border)
            .child(self.name.clone())
    }
}

impl SessionTree {
    /// The section's heading.
    pub const NAME: &str = "Sessions";

    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let filter = cx.new(|cx| InputState::new(window, cx).placeholder("Filter sessions"));
        let typed = cx.subscribe(&filter, |this, filter, event, cx| match event {
            InputEvent::Change => {
                let text = filter.read(cx).value();
                // Enter counts as a change too.
                if text != this.filtered {
                    this.filtered = text;
                    this.update_rows(cx);
                    this.select_first_match(cx);
                }
            }
            InputEvent::PressEnter { .. } => this.open_selected(cx),
            _ => {}
        });
        let changed = cx.observe_global::<Saved>(|this, cx| this.read_sessions(cx));
        let open = window_state::get(cx).open_folders.iter().cloned();
        let mut this = Self {
            focus: cx.focus_handle(),
            tree: Tree::default(),
            open: open.map(Into::into).collect(),
            rows: Rc::default(),
            filter,
            filtered: SharedString::default(),
            selected: None,
            selection: HashSet::new(),
            anchor: None,
            renaming: None,
            menu_row: None,
            deleting: vec![],
            copied: None,
            scroll: UniformListScrollHandle::new(),
            _changes: [typed, changed],
        };
        this.read_sessions(cx);
        this
    }

    pub fn tree(&self) -> &Tree {
        &self.tree
    }

    fn read_sessions(&mut self, cx: &mut Context<Self>) {
        self.tree = Tree::new(cx.global::<Saved>().sessions());
        self.update_rows(cx);
    }

    fn update_rows(&mut self, cx: &mut Context<Self>) {
        self.rows = Rc::new(self.tree.rows(&self.open, &self.filtered));
        cx.notify();
    }

    fn select_first_match(&mut self, cx: &mut Context<Self>) {
        if self.filtered.trim().is_empty() {
            return;
        }
        let is_session = |row: &&Row| matches!(row.kind, Kind::Session { .. });
        let first = self.rows.iter().find(is_session).or(self.rows.first());
        if let Some(id) = first.map(|row| row.id.clone()) {
            self.select(id, cx);
        }
    }

    /// Puts the keyboard in the filter. The next key replaces what it had.
    pub fn focus_filter(&self, window: &mut Window, cx: &mut Context<Self>) {
        self.filter.update(cx, |filter, cx| {
            filter.focus(window, cx);
            filter.select_all(window, cx);
        });
    }

    /// Selects a session or folder and opens the folders around it.
    pub fn reveal(&mut self, id: &str, cx: &mut Context<Self>) {
        let sessions = cx.global::<Saved>().sessions().clone();
        let parent = match sessions.session(id) {
            Some(session) => session.folder.as_deref(),
            None => (sessions.folder(id)).and_then(|folder| folder.parent.as_deref()),
        };
        let around = parent.into_iter().flat_map(|id| sessions.way_up(id));
        let before = self.open.len();
        self.open
            .extend(around.map(|folder| SharedString::from(folder.id.clone())));
        if self.open.len() != before {
            self.remember_open(cx);
        }
        self.update_rows(cx);
        self.select(id.to_owned().into(), cx);
    }

    fn remember_open(&self, cx: &mut Context<Self>) {
        // Without the ones that are gone.
        let sessions = cx.global::<Saved>().sessions().clone();
        let mut open: Vec<String> = (self.open.iter())
            .filter(|id| sessions.folder(id).is_some())
            .map(|id| id.to_string())
            .collect();
        open.sort();
        window_state::change(|state| state.open_folders = open, cx);
    }

    fn set_open(&mut self, folder: &SharedString, open: bool, cx: &mut Context<Self>) {
        let changed = match open {
            true => self.open.insert(folder.clone()),
            false => self.open.remove(folder),
        };
        if changed {
            self.remember_open(cx);
            self.update_rows(cx);
        }
    }

    fn selected_place(&self) -> Option<usize> {
        let selected = self.selected.as_ref()?;
        self.rows.iter().position(|row| row.id == *selected)
    }

    fn selected_row(&self) -> Option<Row> {
        Some(self.rows[self.selected_place()?].clone())
    }

    /// Selects one row, and nothing else.
    fn select(&mut self, id: SharedString, cx: &mut Context<Self>) {
        self.selection = HashSet::from([id.clone()]);
        self.anchor = Some(id.clone());
        self.go_to(id, cx);
    }

    /// Adds a row to the selection, or takes it out.
    fn toggle(&mut self, id: SharedString, cx: &mut Context<Self>) {
        if !self.selection.remove(&id) {
            self.selection.insert(id.clone());
        }
        self.anchor = Some(id.clone());
        self.go_to(id, cx);
    }

    /// Selects everything between this row and where the selection started.
    fn select_up_to(&mut self, id: SharedString, cx: &mut Context<Self>) {
        let place = |id: &SharedString| self.rows.iter().position(|row| row.id == *id);
        let anchor = self.anchor.as_ref().and_then(place);
        let (Some(from), Some(to)) = (anchor, place(&id)) else {
            return self.select(id, cx);
        };
        let range = &self.rows[from.min(to)..=from.max(to)];
        self.selection = range.iter().map(|row| row.id.clone()).collect();
        self.go_to(id, cx);
    }

    fn select_all(&mut self, cx: &mut Context<Self>) {
        self.selection = self.rows.iter().map(|row| row.id.clone()).collect();
        cx.notify();
    }

    /// The selected rows that are in view. What the filter or a closed folder hides doesn't count,
    /// so that nobody changes what they can't see.
    fn selected_rows(&self) -> Vec<Row> {
        let selected = |row: &&Row| self.selection.contains(&row.id);
        self.rows.iter().filter(selected).cloned().collect()
    }

    fn selected_sessions(&self) -> Vec<String> {
        let rows = self.selected_rows();
        let sessions = rows
            .iter()
            .filter(|row| matches!(row.kind, Kind::Session { .. }));
        sessions.map(|row| row.id.to_string()).collect()
    }

    fn go_to(&mut self, id: SharedString, cx: &mut Context<Self>) {
        self.selected = Some(id);
        if let Some(place) = self.selected_place() {
            self.scroll.scroll_to_item(place, ScrollStrategy::Nearest);
        }
        cx.notify();
    }

    fn select_place(&mut self, place: usize, cx: &mut Context<Self>) {
        let last = self.rows.len().saturating_sub(1);
        if let Some(row) = self.rows.get(place.min(last)) {
            self.select(row.id.clone(), cx);
        }
    }

    fn select_next(&mut self, cx: &mut Context<Self>) {
        let next = self.selected_place().map_or(0, |place| place + 1);
        self.select_place(next, cx);
    }

    fn select_previous(&mut self, cx: &mut Context<Self>) {
        let previous = (self.selected_place()).map_or(0, |place| place.saturating_sub(1));
        self.select_place(previous, cx);
    }

    /// Connects to a session, and opens or closes a folder.
    fn open_selected(&mut self, cx: &mut Context<Self>) {
        match self.selected_row() {
            Some(row) => self.open_row(&row, cx),
            None => cx.notify(),
        }
    }

    fn open_row(&mut self, row: &Row, cx: &mut Context<Self>) {
        match row.kind {
            Kind::Folder { open } => self.set_open(&row.id, !open, cx),
            Kind::Session { .. } => cx.emit(TreeEvent::Open(row.id.clone())),
        }
    }

    fn edit(&mut self, row: &Row, cx: &mut Context<Self>) {
        let sessions = cx.global::<Saved>().sessions();
        if let Some(folder) = sessions.folder(&row.id).cloned() {
            cx.emit(TreeEvent::Edit(Editing::Folder(Box::new(folder))));
        } else if let Some(session) = sessions.session(&row.id).cloned() {
            let (session, is_new) = (Box::new(session), false);
            cx.emit(TreeEvent::Edit(Editing::Session { session, is_new }));
        }
    }

    fn edit_selected(&mut self, cx: &mut Context<Self>) {
        cx.emit(TreeEvent::Edit(Editing::Sessions(self.selected_sessions())));
    }

    /// Opens the editor with a copy, which is only saved from there.
    fn clone_session(&mut self, row: &Row, cx: &mut Context<Self>) {
        let sessions = cx.global::<Saved>().sessions();
        let Some(original) = sessions.session(&row.id) else {
            return;
        };
        let taken = |name: &str| sessions.sessions.iter().any(|session| session.name == name);
        let name = (2..)
            .map(|number| format!("{} ({number})", original.name))
            .find(|name| !taken(name));
        let session = SavedSession {
            id: new_id(),
            name: name.unwrap_or_default(),
            ..original.clone()
        };
        let (session, is_new) = (Box::new(session), true);
        cx.emit(TreeEvent::Edit(Editing::Session { session, is_new }));
    }

    fn template_from(&self, row: &Row, cx: &Context<Self>) -> Option<Template> {
        let all = cx.global::<Saved>().sessions();
        Some(all.template_from(all.session(&row.id)?))
    }

    fn connect_like(&mut self, row: &Row, cx: &mut Context<Self>) {
        if let Some(mut template) = self.template_from(row, cx) {
            template.name = format!("Like {}", template.name);
            cx.emit(TreeEvent::ConnectLike(Box::new(template)));
        }
    }

    /// Opens the editor with a copy of a session without its address. A saved login is only copied
    /// if the user wants it.
    fn save_as_template(&mut self, row: &Row, window: &mut Window, cx: &mut Context<Self>) {
        match self.template_from(row, cx) {
            Some(template) if template.has_login() => {
                self.deleting.clear();
                self.copied = Some(template);
                self.focus.focus(window, cx);
                cx.notify();
            }
            Some(template) => edit_copy(template, cx),
            None => {}
        }
    }

    pub fn finish_copy(&mut self, keep_login: bool, cx: &mut Context<Self>) {
        if let Some(template) = self.copied.take() {
            cx.notify();
            match keep_login {
                true => edit_copy(template, cx),
                false => edit_copy(template.without_logins(), cx),
            }
        }
    }

    /// In the selected folder, or beside the selected session.
    fn add_session(&mut self, cx: &mut Context<Self>) {
        let session = SavedSession {
            id: new_id(),
            folder: self.chosen_folder().map(Into::into),
            ..SavedSession::default()
        };
        let (session, is_new) = (Box::new(session), true);
        cx.emit(TreeEvent::Edit(Editing::Session { session, is_new }));
    }

    fn add_folder(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let folder = Folder {
            id: new_id(),
            name: "New folder".into(),
            parent: self.chosen_folder().map(Into::into),
            ..Folder::default()
        };
        let id = folder.id.clone();
        saved::change(
            move |sessions| {
                sessions.put_folder(folder.clone());
            },
            cx,
        );
        if !self.filtered.is_empty() {
            // It may not match, and then its name couldn't be typed.
            (self.filter).update(cx, |filter, cx| filter.set_value("", window, cx));
            self.filtered = SharedString::default();
        }
        self.read_sessions(cx);
        self.reveal(&id, cx);
        self.rename(id.into(), window, cx);
    }

    fn chosen_folder(&self) -> Option<SharedString> {
        let row = self.selected_row()?;
        match row.kind {
            Kind::Folder { .. } => Some(row.id),
            Kind::Session { .. } => row.parent,
        }
    }

    /// Lets the user type another name in the row.
    fn rename(&mut self, id: SharedString, window: &mut Window, cx: &mut Context<Self>) {
        let Some(row) = self.rows.iter().find(|row| row.id == id) else {
            return;
        };
        let name = row.name.clone();
        let input = cx.new(|cx| InputState::new(window, cx).default_value(name));
        input.update(cx, |input, cx| {
            input.focus(window, cx);
            input.select_all(window, cx);
        });
        let events = cx.subscribe_in(&input, window, |this, _, event, window, cx| match event {
            InputEvent::PressEnter { .. } => {
                this.finish_renaming(cx);
                this.focus.focus(window, cx);
            }
            InputEvent::Blur => this.finish_renaming(cx),
            _ => {}
        });
        self.renaming = Some((id, input, events));
        cx.notify();
    }

    fn finish_renaming(&mut self, cx: &mut Context<Self>) {
        let Some((id, input, _)) = self.renaming.take() else {
            return;
        };
        cx.notify();
        let name = input.read(cx).value().trim().to_owned();
        let unchanged = self
            .rows
            .iter()
            .any(|row| row.id == id && *row.name == *name);
        if name.is_empty() || unchanged {
            return;
        }
        let change = move |sessions: &mut Sessions| {
            if let Some(mut session) = sessions.session(&id).cloned() {
                session.name = name.clone();
                sessions.put_session(session);
            } else if let Some(mut folder) = sessions.folder(&id).cloned() {
                folder.name = name.clone();
                sessions.put_folder(folder);
            }
        };
        saved::change(change, cx);
    }

    /// Everything that is selected.
    fn ask_to_delete(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.copied = None;
        self.deleting = self.selected_rows();
        self.focus.focus(window, cx);
        cx.notify();
    }

    fn delete(&mut self, cx: &mut Context<Self>) {
        let rows = std::mem::take(&mut self.deleting);
        let Some(first) = rows.first() else {
            return;
        };
        let place = self.rows.iter().position(|other| other.id == first.id);
        let change = move |sessions: &mut settings::Sessions| {
            rows.iter().for_each(|row| sessions.remove(&row.id));
        };
        saved::change(change, cx);
        self.read_sessions(cx);
        // So that the arrow keys go on from here.
        if let Some(place) = place {
            self.select_place(place, cx);
        }
    }

    fn move_to(
        &mut self,
        ids: Vec<SharedString>,
        folder: Option<SharedString>,
        cx: &mut Context<Self>,
    ) {
        let moved = ids.clone();
        let change = move |sessions: &mut Sessions| {
            for id in &moved {
                sessions.move_to(id, folder.as_deref());
            }
        };
        saved::change(change, cx);
        self.read_sessions(cx);
        if let Some(last) = ids.last().cloned() {
            self.anchor = Some(last.clone());
            self.selection = ids.into_iter().collect();
            self.go_to(last, cx);
        }
    }

    fn key_down(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let key = event.keystroke.key.as_str();
        // The text fields have handled it, and it would now replace selected text.
        if key == "enter" && !self.focus.is_focused(window) {
            cx.stop_propagation();
            return;
        }
        if self.renaming.is_some() {
            if key == "escape" {
                self.renaming = None;
                self.focus.focus(window, cx);
                cx.notify();
                cx.stop_propagation();
            }
            return;
        }
        if !self.deleting.is_empty() {
            match key {
                "escape" => self.deleting.clear(),
                "enter" => self.delete(cx),
                _ => return,
            }
            cx.notify();
            cx.stop_propagation();
            return;
        }
        if self.copied.is_some() && key == "escape" {
            self.copied = None;
            cx.notify();
            cx.stop_propagation();
            return;
        }
        if !self.focus.is_focused(window) {
            // In the filter.
            if key == "escape" {
                if self.filtered.is_empty() {
                    cx.emit(TreeEvent::Leave);
                } else {
                    (self.filter).update(cx, |filter, cx| filter.set_value("", window, cx));
                    self.filtered = SharedString::default();
                    self.update_rows(cx);
                    self.select_again(cx);
                }
                cx.stop_propagation();
            }
            return;
        }
        let held = event.keystroke.modifiers;
        if held.secondary(cx) && !held.alt && !held.shift && key == "a" {
            self.select_all(cx);
            cx.stop_propagation();
            return;
        }
        if held.control || held.alt || held.platform {
            return;
        }
        if held.shift && ["down", "up"].contains(&key) {
            let place = self.selected_place().unwrap_or(0);
            let next = match key {
                "down" => place + 1,
                _ => place.saturating_sub(1),
            };
            if let Some(row) = self.rows.get(next) {
                self.select_up_to(row.id.clone(), cx);
            }
            cx.stop_propagation();
            return;
        }
        let row = self.selected_row();
        match key {
            "down" => self.select_next(cx),
            "up" => self.select_previous(cx),
            "home" => self.select_place(0, cx),
            "end" => self.select_place(usize::MAX, cx),
            "enter" => self.open_selected(cx),
            "escape" => cx.emit(TreeEvent::Leave),
            "left" => match row {
                Some(Row {
                    kind: Kind::Folder { open: true },
                    id,
                    ..
                }) if self.filtered.trim().is_empty() => self.set_open(&id, false, cx),
                Some(Row {
                    parent: Some(parent),
                    ..
                }) => self.select(parent, cx),
                _ => {}
            },
            "right" => match row.as_ref().map(|row| &row.kind) {
                Some(Kind::Folder { open: false }) => self.open_selected(cx),
                Some(Kind::Folder { open: true }) => self.select_next(cx),
                _ => {}
            },
            "f2" => {
                if let Some(row) = row {
                    self.rename(row.id, window, cx);
                }
            }
            "delete" => self.ask_to_delete(window, cx),
            // Typing anything else starts a new filter.
            _ => {
                let typed = event.keystroke.key_char.as_deref().unwrap_or_default();
                if typed.trim().is_empty() {
                    return;
                }
                self.filter.update(cx, |filter, cx| {
                    filter.focus(window, cx);
                    filter.select_all(window, cx);
                    filter.replace(typed.to_owned(), window, cx);
                });
            }
        }
        cx.stop_propagation();
    }

    fn choose_import(&mut self, folder: Option<SharedString>, cx: &mut Context<Self>) {
        let chosen = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: Some("Import".into()),
        });
        cx.spawn(async move |this, cx| {
            // The outer error means that the window is closing.
            let Ok(chosen) = chosen.await else {
                return;
            };
            // This fails when the window has closed.
            let _ = this.update(cx, |_, cx| match chosen {
                Ok(Some(files)) => {
                    if let Some(file) = files.into_iter().next() {
                        cx.emit(TreeEvent::Import { file, folder });
                    }
                }
                Ok(None) => {}
                // Some Linux desktops have none.
                Err(_) => {
                    let problem = "No file picker opened. Drop the file on the sessions instead.";
                    saved::show_problem(problem.into(), cx);
                }
            });
        })
        .detach();
    }

    /// Writes a folder with everything in it, or all sessions, to a file that the user chooses.
    fn export(&mut self, folder: Option<&Row>, cx: &mut Context<Self>) {
        let sessions = cx.global::<Saved>().sessions().clone();
        let credentials = cx.global::<Logins>().credentials().clone();
        let id = folder.map(|row| row.id.clone());
        let name = folder.map_or("sessions", |row| &row.name);
        // Some characters can't be in the name of a file.
        let name = name.replace(
            |char: char| char.is_control() || "<>:\"/\\|?*".contains(char),
            "_",
        );
        let directory = std::env::home_dir().unwrap_or_default();
        let chosen = cx.prompt_for_new_path(&directory, Some(&format!("{name}.toml")));
        cx.spawn(async move |_, cx| {
            let Ok(chosen) = chosen.await else {
                return;
            };
            let result = match chosen {
                Ok(Some(path)) => {
                    let part =
                        async move { sessions.part(id.as_deref()).export(&path, &credentials) };
                    cx.background_executor().spawn(part).await
                }
                Ok(None) => Ok(()),
                Err(_) => Err("No file picker opened, so nothing was exported.".into()),
            };
            if let Err(problem) = result {
                cx.update(|cx| saved::show_problem(problem, cx));
            }
        })
        .detach();
    }

    /// Keeps what is selected in view after other rows came back.
    fn select_again(&mut self, cx: &mut Context<Self>) {
        if let Some(id) = self.selected.clone() {
            self.reveal(&id, cx);
        }
    }

    /// For the section's heading.
    pub fn buttons(&self, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let add = header_button("new-session", IconName::Plus, "New session")
            .on_click(cx.listener(|this, _, _, cx| this.add_session(cx)));
        let add_folder = header_button("new-folder", IconName::Folder, "New folder")
            .on_click(cx.listener(|this, _, window, cx| this.add_folder(window, cx)));
        let tree = cx.weak_entity();
        let more = header_button("more", IconName::Ellipsis, "Import and export")
            .dropdown_menu_with_anchor(Anchor::TopRight, move |menu, _, cx| {
                let nothing = cx.global::<Saved>().sessions().sessions.is_empty();
                menu.item(menu_item("Import sessions…", &tree, |tree, _, cx| {
                    tree.choose_import(None, cx);
                }))
                .item(
                    menu_item("Export all sessions…", &tree, |tree, _, cx| {
                        tree.export(None, cx);
                    })
                    .disabled(nothing),
                )
            });
        vec![
            add.into_any_element(),
            add_folder.into_any_element(),
            more.into_any_element(),
        ]
    }

    fn row(&self, place: usize, cx: &mut Context<Self>) -> AnyElement {
        let row = self.rows[place].clone();
        let theme = cx.theme();
        let (quiet, accent) = (theme.muted_foreground, theme.ring);
        let selected = self.selection.contains(&row.id);
        let renaming = (self.renaming.as_ref())
            .filter(|(id, ..)| *id == row.id)
            .map(|(_, input, _)| input);
        let is_folder = matches!(row.kind, Kind::Folder { .. });
        // A drop on a session goes to the folder that it is in.
        let target = match is_folder {
            true => Some(row.id.clone()),
            false => row.parent.clone(),
        };
        let arrow = match row.kind {
            Kind::Folder { open: true } => Some(IconName::ChevronDown),
            Kind::Folder { open: false } => Some(IconName::ChevronRight),
            Kind::Session { .. } => None,
        };
        let sign = row.mark.map(|mark| mark::sign(mark, px(11.)));
        // A session has it where a folder has its arrow.
        let (sign, folder_sign) = match is_folder {
            true => (None, sign),
            false => (sign, None),
        };
        let name = match renaming {
            Some(input) => div().flex_1().min_w_0().child(
                Input::new(input)
                    .xsmall()
                    .h(px(18.))
                    .px_0p5()
                    .text_size(TEXT_SIZE)
                    .aria_label("Name"),
            ),
            None => div()
                .flex_1()
                .min_w_0()
                .truncate()
                .when(is_folder, |name| name.text_color(quiet))
                .child(row.name.clone()),
        };
        let label = match row.kind {
            Kind::Session { label, .. } if renaming.is_none() => Some(
                div()
                    .flex_none()
                    .text_size(px(10.5))
                    .text_color(quiet)
                    .child(label),
            ),
            _ => None,
        };
        // A row that is selected takes the others along.
        let several = selected && self.selection.len() > 1;
        let dragged = match several {
            true => {
                let rows = self.selected_rows();
                DraggedRow {
                    name: format!("{} selected", rows.len()).into(),
                    ids: rows.into_iter().map(|row| row.id).collect(),
                }
            }
            false => DraggedRow {
                ids: vec![row.id.clone()],
                name: row.name.clone(),
            },
        };
        let menu_row = row.clone();
        let this = cx.weak_entity();
        let element = div()
            .id(("session", place))
            .flex()
            .items_center()
            .gap_1()
            .h(ROW_HEIGHT)
            .w_full()
            .pl(px(8. + INDENT * row.depth as f32))
            .pr_3()
            .when(selected, |element| element.bg(accent.opacity(0.2)))
            .when(!selected, |element| {
                element.hover(|style| style.bg(gpui::white().opacity(0.05)))
            })
            .child(
                div()
                    .flex_none()
                    .w(px(12.))
                    .children(arrow.map(|arrow| Icon::new(arrow).size(px(12.)).text_color(quiet)))
                    .children(sign),
            )
            .children(folder_sign)
            .child(name)
            .children(label);
        if renaming.is_some() {
            return element.into_any_element();
        }
        let tooltip = match &row.kind {
            Kind::Session { details, .. } if self.menu_row.as_ref() != Some(&row.id) => {
                Some(match row.mark {
                    Some(mark) => format!("{details}\nMarked {}", mark::name(mark)).into(),
                    None => details.clone(),
                })
            }
            _ => None,
        };
        let pressed = row.id.clone();
        let pressed_right = row.id.clone();
        element
            .when_some(tooltip, |element, tooltip| {
                element.tooltip(move |window, cx| Tooltip::new(tooltip.clone()).build(window, cx))
            })
            .on_hover(cx.listener(|this, hovered: &bool, _, cx| {
                if *hovered && this.menu_row.take().is_some() {
                    cx.notify();
                }
            }))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, event: &MouseDownEvent, _, cx| {
                    let id = pressed.clone();
                    if event.modifiers.shift {
                        this.select_up_to(id, cx);
                    } else if event.modifiers.secondary(cx) {
                        this.toggle(id, cx);
                    } else if !several {
                        this.select(id, cx);
                    }
                }),
            )
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(move |this, _, _, cx| {
                    this.menu_row = Some(pressed_right.clone());
                    if !several {
                        this.select(pressed_right.clone(), cx);
                    }
                    cx.notify();
                }),
            )
            .on_click(cx.listener(move |this, event: &ClickEvent, _, cx| {
                let held = event.modifiers();
                if held.shift || held.secondary(cx) {
                    return;
                }
                // Not at the press, which could also start dragging all of them.
                if several {
                    this.select(row.id.clone(), cx);
                }
                // A folder opens at the first click, and a second one doesn't close it again.
                let wanted = if is_folder { 1 } else { 2 };
                if event.click_count() == wanted {
                    this.open_row(&row, cx);
                }
            }))
            .on_drag(dragged, |dragged, _, _, cx| cx.new(|_| dragged.clone()))
            .drag_over::<DraggedRow>(move |style, _, _, _| style.bg(accent.opacity(0.3)))
            .on_drop(cx.listener(move |this, dragged: &DraggedRow, _, cx| {
                cx.stop_propagation();
                this.move_to(dragged.ids.clone(), target.clone(), cx);
            }))
            .context_menu(move |menu, _, cx| {
                // The press has already selected the row.
                let (rows, sessions) = this.upgrade().map_or((0, 0), |tree| {
                    let tree = tree.read(cx);
                    (tree.selected_rows().len(), tree.selected_sessions().len())
                });
                match rows {
                    0 | 1 => row_menu(menu, &menu_row, &this),
                    rows => selection_menu(menu, rows, sessions, &this),
                }
            })
            .into_any_element()
    }

    fn rows(&mut self, range: Range<usize>, cx: &mut Context<Self>) -> Vec<AnyElement> {
        range.map(|place| self.row(place, cx)).collect()
    }

    /// What to say when there are no rows.
    fn empty(&self, cx: &Context<Self>) -> impl IntoElement + use<> {
        let text = match self.filtered.trim().is_empty() {
            true => {
                "No saved sessions yet. Use + to add one, \"Save session\" in Quick Connect, or … to import a file."
            }
            false => "Nothing matches.",
        };
        let quiet = cx.theme().muted_foreground;
        div().px_2().py_1().text_color(quiet).child(text)
    }

    fn confirmation(&self, cx: &mut Context<Self>) -> Option<impl IntoElement + use<>> {
        let sessions = cx.global::<Saved>().sessions();
        // A session can be selected together with a folder around it.
        let mut left = (**sessions).clone();
        (self.deleting.iter()).for_each(|row| left.remove(&row.id));
        let what = match &self.deleting[..] {
            [] => return None,
            [row] => match (&row.kind, sessions.count_in(&row.id)) {
                (Kind::Session { .. }, _) => format!("Delete \"{}\"?", row.name),
                (_, 0) => format!("Delete the folder \"{}\"?", row.name),
                (_, 1) => format!("Delete the folder \"{}\" and its session?", row.name),
                (_, count) => format!(
                    "Delete the folder \"{}\" and its {count} sessions?",
                    row.name
                ),
            },
            _ => {
                let folders = sessions.folders.len() - left.folders.len();
                let sessions = sessions.sessions.len() - left.sessions.len();
                match folders {
                    0 => format!("Delete {sessions} sessions?"),
                    _ => format!(
                        "Delete {} and {}?",
                        count(folders, "folder"),
                        count(sessions, "session")
                    ),
                }
            }
        };
        let (cut_off, templates) = left.count_cut_off(sessions);
        let users = saved::users(cut_off, templates);
        let cut_off = users.map(|users| match cut_off + templates {
            1 => format!("{users} goes through it, and can't connect then."),
            _ => format!("{users} go through it, and can't connect then."),
        });
        let delete = small_button("delete", "Delete")
            .danger()
            .on_click(cx.listener(|this, _, _, cx| this.delete(cx)));
        let cancel = small_button("keep", "Cancel").on_click(cx.listener(|this, _, _, cx| {
            this.deleting.clear();
            cx.notify();
        }));
        Some(
            div()
                .flex_none()
                .flex()
                .flex_col()
                .gap_2()
                .p_2()
                .border_t_1()
                .border_color(cx.theme().border)
                .child(what)
                .children(cut_off)
                .child(div().flex().gap_2().child(delete).child(cancel)),
        )
    }

    fn login_question(&self, cx: &mut Context<Self>) -> Option<impl IntoElement + use<>> {
        let name = &self.copied.as_ref()?.name;
        let answer = |id, label, keep| {
            small_button(id, label)
                .on_click(cx.listener(move |this, _, _, cx| this.finish_copy(keep, cx)))
        };
        let cancel = small_button("no-copy", "Cancel").on_click(cx.listener(|this, _, _, cx| {
            this.copied = None;
            cx.notify();
        }));
        let question = format!(
            "\"{name}\" has a saved login. Should the template use it too? Otherwise you are asked \
             when you connect."
        );
        Some(
            div()
                .flex_none()
                .flex()
                .flex_col()
                .gap_2()
                .p_2()
                .border_t_1()
                .border_color(cx.theme().border)
                .child(question)
                .child(
                    div()
                        .flex()
                        .flex_wrap()
                        .gap_2()
                        .child(answer("keep-login", "Use it", true))
                        .child(answer("leave-login", "Leave it out", false))
                        .child(cancel),
                ),
        )
    }
}

fn edit_copy(template: Template, cx: &mut Context<SessionTree>) {
    let (template, is_new) = (Box::new(template), true);
    cx.emit(TreeEvent::Edit(Editing::Template { template, is_new }));
}

fn count(number: usize, what: &str) -> String {
    match number {
        1 => format!("1 {what}"),
        number => format!("{number} {what}s"),
    }
}

/// An item that does something with the tree after the menu has closed, which gives the keyboard back
/// to where it was.
fn menu_item(
    label: impl Into<SharedString>,
    tree: &WeakEntity<SessionTree>,
    act: impl Fn(&mut SessionTree, &mut Window, &mut Context<SessionTree>) + 'static,
) -> PopupMenuItem {
    let (tree, act) = (tree.clone(), Rc::new(act));
    PopupMenuItem::new(label).on_click(move |_, window, cx| {
        let (tree, act) = (tree.clone(), act.clone());
        window.defer(cx, move |window, cx| {
            // This fails when the window is closing.
            let _ = tree.update(cx, |tree, cx| act(tree, window, cx));
        });
    })
}

/// For several rows, of which some are sessions.
fn selection_menu(
    menu: PopupMenu,
    rows: usize,
    sessions: usize,
    tree: &WeakEntity<SessionTree>,
) -> PopupMenu {
    let edit = format!("Edit {}", count(sessions, "session"));
    let edit = menu_item(edit, tree, |tree, _, cx| tree.edit_selected(cx));
    let delete = menu_item(
        format!("Delete {rows} selected"),
        tree,
        |tree, window, cx| {
            tree.ask_to_delete(window, cx);
        },
    );
    menu.item(edit.disabled(sessions == 0))
        .separator()
        .item(delete)
}

fn row_menu(menu: PopupMenu, row: &Row, tree: &WeakEntity<SessionTree>) -> PopupMenu {
    type Act = fn(&mut SessionTree, Row, &mut Window, &mut Context<SessionTree>);
    let item = |label: &'static str, act: Act| {
        let row = row.clone();
        menu_item(label, tree, move |tree, window, cx| {
            act(tree, row.clone(), window, cx);
        })
    };
    let edit = item("Edit", |tree, row, _, cx| tree.edit(&row, cx));
    let menu = match row.kind {
        Kind::Folder { .. } => menu.item(edit),
        Kind::Session { .. } => menu
            .item(item("Open", |tree, row, _, cx| tree.open_row(&row, cx)))
            .item(edit)
            .item(item("Clone", |tree, row, _, cx| {
                tree.clone_session(&row, cx)
            }))
            .separator()
            .item(item(
                "Connect to another address like this…",
                |tree, row, _, cx| tree.connect_like(&row, cx),
            ))
            .item(item("Save as template…", |tree, row, window, cx| {
                tree.save_as_template(&row, window, cx);
            })),
    };
    menu.separator()
        .item(item("New session", |tree, _, _, cx| tree.add_session(cx)))
        .item(item("New folder", |tree, _, window, cx| {
            tree.add_folder(window, cx);
        }))
        .separator()
        .when(matches!(row.kind, Kind::Folder { .. }), |menu| {
            menu.item(item("Import here…", |tree, row, _, cx| {
                tree.choose_import(Some(row.id), cx);
            }))
            .item(item("Export folder…", |tree, row, _, cx| {
                tree.export(Some(&row), cx);
            }))
            .separator()
        })
        .item(item("Rename", |tree, row, window, cx| {
            tree.rename(row.id, window, cx);
        }))
        .item(item("Delete", |tree, _, window, cx| {
            tree.ask_to_delete(window, cx);
        }))
}

impl Render for SessionTree {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let list = uniform_list(
            "sessions",
            self.rows.len(),
            cx.processor(|this, range, _, cx| this.rows(range, cx)),
        )
        .size_full()
        .track_scroll(&self.scroll);
        let empty = self.rows.is_empty().then(|| self.empty(cx));
        let filter = Input::new(&self.filter)
            .xsmall()
            .h(px(20.))
            .text_size(TEXT_SIZE)
            .aria_label("Filter sessions");
        let accent = cx.theme().ring;
        div()
            .size_full()
            .flex()
            .flex_col()
            .on_key_down(cx.listener(Self::key_down))
            .child(
                div()
                    .flex_none()
                    .px_2()
                    .pb_1()
                    .capture_action(cx.listener(|this, _: &MoveDown, _, cx| this.select_next(cx)))
                    .capture_action(cx.listener(|this, _: &MoveUp, _, cx| this.select_previous(cx)))
                    .child(filter),
            )
            .child(
                div()
                    .id("session-list")
                    .track_focus(&self.focus)
                    .relative()
                    .flex_1()
                    .min_h_0()
                    .drag_over::<DraggedRow>(move |style, _, _, _| style.bg(accent.opacity(0.07)))
                    // Below the rows is the top level.
                    .on_drop(cx.listener(|this, dragged: &DraggedRow, _, cx| {
                        this.move_to(dragged.ids.clone(), None, cx);
                    }))
                    .drag_over::<ExternalPaths>(move |style, _, _, _| {
                        style.bg(accent.opacity(0.07))
                    })
                    .on_drop(cx.listener(|_, files: &ExternalPaths, _, cx| {
                        if let Some(file) = files.paths().first().cloned() {
                            cx.emit(TreeEvent::Import { file, folder: None });
                        }
                    }))
                    .children(empty)
                    .child(list)
                    .vertical_scrollbar(&self.scroll),
            )
            .children(self.confirmation(cx))
            .children(self.login_question(cx))
    }
}
