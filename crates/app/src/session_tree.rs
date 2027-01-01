//! The saved sessions in the sidebar: a filter and a tree of folders.

use std::collections::HashSet;
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::rc::Rc;

use gpui::{
    Anchor, AnyElement, App, AppContext as _, ClickEvent, Context, Entity, EventEmitter,
    ExternalPaths, FocusHandle, Focusable as _, InteractiveElement as _, IntoElement, KeyDownEvent,
    MouseButton, ParentElement as _, PathPromptOptions, Pixels, Render, ScrollStrategy,
    SharedString, StatefulInteractiveElement as _, Styled as _, Subscription,
    UniformListScrollHandle, WeakEntity, Window, div, prelude::FluentBuilder as _, px,
    uniform_list,
};
use gpui_kit::component::{
    ActiveTheme as _, Icon, IconName, Sizable as _,
    button::ButtonVariants as _,
    input::{Input, InputEvent, InputState, MoveDown, MoveUp},
    menu::{ContextMenuExt as _, DropdownMenu as _, PopupMenu, PopupMenuItem},
    scroll::ScrollableElement as _,
    tooltip::Tooltip,
};
use settings::{Folder, SavedSession, Sessions, new_id};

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
    Edit {
        session: Box<SavedSession>,
        is_new: bool,
    },
    /// Show what is in a file. It goes into the folder, if there is one.
    Import {
        file: PathBuf,
        folder: Option<SharedString>,
    },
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
    selected: Option<SharedString>,
    /// The folder or session whose name is being typed.
    renaming: Option<(SharedString, Entity<InputState>, Subscription)>,
    /// Waits for the user to confirm.
    deleting: Option<Row>,
    scroll: UniformListScrollHandle,
    _changes: [Subscription; 2],
}

/// A row on its way to another folder.
#[derive(Clone)]
struct DraggedRow {
    id: SharedString,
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
            renaming: None,
            deleting: None,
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

    pub fn has_keyboard(&self, window: &Window, cx: &App) -> bool {
        let filter = self.filter.read(cx).focus_handle(cx);
        let name = (self.renaming.as_ref()).map(|(_, input, _)| input.read(cx).focus_handle(cx));
        let mut handles = [&self.focus, &filter].into_iter().chain(&name);
        handles.any(|handle| handle.is_focused(window))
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

    fn select(&mut self, id: SharedString, cx: &mut Context<Self>) {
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
        if let Some(session) = sessions.session(&row.id).cloned() {
            let (session, is_new) = (Box::new(session), false);
            cx.emit(TreeEvent::Edit { session, is_new });
        }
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
        cx.emit(TreeEvent::Edit { session, is_new });
    }

    /// In the selected folder, or beside the selected session.
    fn add_session(&mut self, cx: &mut Context<Self>) {
        let session = SavedSession {
            id: new_id(),
            folder: self.chosen_folder().map(Into::into),
            ..SavedSession::default()
        };
        let (session, is_new) = (Box::new(session), true);
        cx.emit(TreeEvent::Edit { session, is_new });
    }

    fn add_folder(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let folder = Folder {
            id: new_id(),
            name: "New folder".into(),
            parent: self.chosen_folder().map(Into::into),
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

    fn ask_to_delete(&mut self, row: Row, window: &mut Window, cx: &mut Context<Self>) {
        self.deleting = Some(row);
        self.focus.focus(window, cx);
        cx.notify();
    }

    fn delete(&mut self, cx: &mut Context<Self>) {
        let Some(row) = self.deleting.take() else {
            return;
        };
        let place = self.rows.iter().position(|other| other.id == row.id);
        saved::change(move |sessions| sessions.remove(&row.id), cx);
        self.read_sessions(cx);
        // So that the arrow keys go on from here.
        if let Some(place) = place {
            self.select_place(place, cx);
        }
    }

    fn move_to(&mut self, id: SharedString, folder: Option<SharedString>, cx: &mut Context<Self>) {
        let moved = id.clone();
        let change = move |sessions: &mut Sessions| {
            sessions.move_to(&moved, folder.as_deref());
        };
        saved::change(change, cx);
        self.read_sessions(cx);
        self.select(id, cx);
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
        if self.deleting.is_some() {
            match key {
                "escape" => self.deleting = None,
                "enter" => self.delete(cx),
                _ => return,
            }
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
        if held.control || held.alt || held.platform {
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
            "delete" => {
                if let Some(row) = row {
                    self.ask_to_delete(row, window, cx);
                }
            }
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
                    let writing = async move { write_export(&sessions, id.as_deref(), &path) };
                    cx.background_executor().spawn(writing).await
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
        let selected = self.selected.as_ref() == Some(&row.id);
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
        let dragged = DraggedRow {
            id: row.id.clone(),
            name: row.name.clone(),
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
                    .children(arrow.map(|arrow| Icon::new(arrow).size(px(12.)).text_color(quiet))),
            )
            .child(name)
            .children(label);
        if renaming.is_some() {
            return element.into_any_element();
        }
        let tooltip = match &row.kind {
            Kind::Session { details, .. } => Some(details.clone()),
            Kind::Folder { .. } => None,
        };
        let pressed = row.id.clone();
        let pressed_right = row.id.clone();
        element
            .when_some(tooltip, |element, tooltip| {
                element.tooltip(move |window, cx| Tooltip::new(tooltip.clone()).build(window, cx))
            })
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, _, _, cx| this.select(pressed.clone(), cx)),
            )
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(move |this, _, _, cx| this.select(pressed_right.clone(), cx)),
            )
            .on_click(cx.listener(move |this, event: &ClickEvent, _, cx| {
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
                this.move_to(dragged.id.clone(), target.clone(), cx);
            }))
            .context_menu(move |menu, _, _| row_menu(menu, &menu_row, &this))
            .into_any_element()
    }

    fn rows(&mut self, range: Range<usize>, cx: &mut Context<Self>) -> Vec<AnyElement> {
        range.map(|place| self.row(place, cx)).collect()
    }

    /// What to say when there are no rows.
    fn empty(&self, cx: &Context<Self>) -> impl IntoElement + use<> {
        let text = match self.filtered.trim().is_empty() {
            true => {
                "No saved sessions yet. Use + to add one, Save in Quick Connect, or … to import a file."
            }
            false => "Nothing matches.",
        };
        let quiet = cx.theme().muted_foreground;
        div().px_2().py_1().text_color(quiet).child(text)
    }

    fn confirmation(&self, cx: &mut Context<Self>) -> Option<impl IntoElement + use<>> {
        let row = self.deleting.as_ref()?;
        let sessions = cx.global::<Saved>().sessions();
        let count = sessions.count_in(&row.id);
        let what = match (&row.kind, count) {
            (Kind::Session { .. }, _) => format!("Delete \"{}\"?", row.name),
            (_, 0) => format!("Delete the folder \"{}\"?", row.name),
            (_, 1) => format!("Delete the folder \"{}\" and its session?", row.name),
            (_, count) => format!(
                "Delete the folder \"{}\" and its {count} sessions?",
                row.name
            ),
        };
        let delete = small_button("delete", "Delete")
            .danger()
            .on_click(cx.listener(|this, _, _, cx| this.delete(cx)));
        let cancel = small_button("keep", "Cancel").on_click(cx.listener(|this, _, _, cx| {
            this.deleting = None;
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
                .child(div().flex().gap_2().child(delete).child(cancel)),
        )
    }
}

/// An item that does something with the tree after the menu has closed, which gives the keyboard back
/// to where it was.
fn menu_item(
    label: &'static str,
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

fn write_export(sessions: &Sessions, folder: Option<&str>, path: &Path) -> Result<(), String> {
    sessions.part(folder).export(path)
}

fn row_menu(menu: PopupMenu, row: &Row, tree: &WeakEntity<SessionTree>) -> PopupMenu {
    type Act = fn(&mut SessionTree, Row, &mut Window, &mut Context<SessionTree>);
    let item = |label: &'static str, act: Act| {
        let row = row.clone();
        menu_item(label, tree, move |tree, window, cx| {
            act(tree, row.clone(), window, cx);
        })
    };
    let menu = match row.kind {
        Kind::Folder { .. } => menu,
        Kind::Session { .. } => menu
            .item(item("Open", |tree, row, _, cx| tree.open_row(&row, cx)))
            .item(item("Edit", |tree, row, _, cx| tree.edit(&row, cx)))
            .item(item("Clone", |tree, row, _, cx| {
                tree.clone_session(&row, cx)
            }))
            .separator(),
    };
    menu.item(item("New session", |tree, _, _, cx| tree.add_session(cx)))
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
        .item(item("Delete", |tree, row, window, cx| {
            tree.ask_to_delete(row, window, cx);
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
                        this.move_to(dragged.id.clone(), None, cx);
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
    }
}
