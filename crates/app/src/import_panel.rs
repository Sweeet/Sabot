//! Shows what an import file holds before any of it is saved.

use std::path::PathBuf;
use std::sync::Arc;

use gpui::{
    AppContext as _, Context, Div, Entity, EventEmitter, FocusHandle, FontWeight,
    InteractiveElement as _, IntoElement, KeyDownEvent, ParentElement as _, Render, SharedString,
    StatefulInteractiveElement as _, Styled as _, Subscription, Task, Window, div,
    prelude::FluentBuilder as _, px,
};
use gpui_kit::component::{
    ActiveTheme as _, Disableable as _, Sizable as _,
    button::{Button, ButtonVariants as _},
    checkbox::Checkbox,
    input::{InputEvent, InputState},
    menu::{DropdownMenu as _, PopupMenuItem},
};
use settings::{
    Added, Asked, Column, Columns, Destination, Found, Import, Sessions, Table, new_id,
};

use crate::logins::Logins;
use crate::panel::small_button;
use crate::quick_connect::{hint, row, small_input};
use crate::saved::{self, Saved};
use crate::theme::TEXT_SIZE;
use crate::tree::folder_paths;

/// Of the folders, and of the names for each reason to skip some.
const MOST_FOLDERS: usize = 100;
const MOST_NAMES: usize = 5;

const COLUMNS: [(Column, &str); 7] = [
    (Column::Name, "Name"),
    (Column::Folder, "Folder"),
    (Column::Address, "Address"),
    (Column::Port, "Port"),
    (Column::User, "User"),
    (Column::Protocol, "Protocol"),
    (Column::Notes, "Notes"),
];

pub enum ImportEvent {
    Dismiss,
    Imported {
        /// Where they are now, unless that is the top level.
        folder: Option<String>,
    },
}

enum File {
    Reading,
    /// Why it can't be read.
    Failed(SharedString),
    Sessions(Arc<Found>),
    Table(Arc<Table>, Columns),
}

/// What would happen if the user agreed now.
struct Preview {
    found: Arc<Found>,
    asked: Asked,
    /// The names of credentials that sessions would get from folders that are here already.
    from_folders: Vec<String>,
    added: Added,
    /// The folders of the file that have sessions of their own, and how many.
    folders: Vec<(String, usize)>,
}

pub struct ImportPanel {
    focus: FocusHandle,
    file_name: SharedString,
    file: File,
    /// The chosen folder, or `None` for a new one.
    place: Option<Destination>,
    new_folder: Entity<InputState>,
    new_id: String,
    /// Whether sessions may log in with credentials that are saved here.
    use_credentials: bool,
    /// `None` while it is worked out.
    preview: Option<Preview>,
    working: Task<()>,
    _changes: [Subscription; 2],
}

impl EventEmitter<ImportEvent> for ImportPanel {}

impl ImportPanel {
    /// Goes into the folder with this ID, or into a new one. The user can change that.
    pub fn new(
        path: PathBuf,
        folder: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let text = |part: Option<&std::ffi::OsStr>| {
            part.map_or_else(String::new, |part| part.to_string_lossy().into_owned())
        };
        let name = text(path.file_stem());
        let new_folder = cx.new(|cx| InputState::new(window, cx).default_value(name));
        let typed = cx.subscribe(&new_folder, |this, _, event, cx| match event {
            InputEvent::Change => this.update_preview(cx),
            InputEvent::PressEnter { .. } => this.accept(cx),
            _ => {}
        });
        let changed = cx.observe_global::<Saved>(|this, cx| this.update_preview(cx));
        let focus = cx.focus_handle();
        focus.focus(window, cx);
        let file_name = text(path.file_name()).into();
        let working = cx.spawn(async move |this, cx| {
            let reading = async move { Import::read(&path) };
            let read = cx.background_executor().spawn(reading).await;
            // This fails when the panel has closed.
            let _ = this.update(cx, |this, cx| {
                this.file = match read {
                    Ok(Import::Sessions(found)) => File::Sessions(found.into()),
                    Ok(Import::Table(table)) => {
                        let columns = table.guess();
                        File::Table(table.into(), columns)
                    }
                    Err(error) => File::Failed(error.into()),
                };
                this.update_preview(cx);
            });
        });
        Self {
            focus,
            file_name,
            file: File::Reading,
            place: folder.map(|folder| Destination::Folder(Some(folder))),
            new_folder,
            new_id: new_id(),
            use_credentials: false,
            preview: None,
            working,
            _changes: [typed, changed],
        }
    }

    fn destination(&self, cx: &Context<Self>) -> Destination {
        let named = || Destination::Named {
            id: self.new_id.clone(),
            name: self.new_folder.read(cx).value().trim().into(),
        };
        self.place.clone().unwrap_or_else(named)
    }

    /// Works it out in the background, because a file can have thousands of sessions.
    fn update_preview(&mut self, cx: &mut Context<Self>) {
        cx.notify();
        let (found, table) = match &self.file {
            // The task is still reading the file.
            File::Reading => return,
            File::Failed(_) => return,
            File::Sessions(found) => (Some(found.clone()), None),
            File::Table(table, columns) => (None, Some((table.clone(), *columns))),
        };
        self.preview = None;
        let to = self.destination(cx);
        let saved = cx.global::<Saved>().sessions().clone();
        let credentials = cx.global::<Logins>().credentials().clone();
        let allowed = self.use_credentials;
        let working = async move {
            let mut found = match table {
                Some((table, columns)) => table.sessions(&columns),
                None => found.as_deref().cloned().unwrap_or_default(),
            };
            let asked = found.link_credentials(&credentials, allowed);
            let mut all = Sessions::clone(&saved);
            let added = all.import(&found.sessions, &to);
            let used = all.credentials_from(&saved.folders, added.sessions);
            let used = used.iter().filter_map(|id| credentials.get(id));
            let from_folders = used.map(|credential| credential.name.clone()).collect();
            let folders = folders(&found.sessions);
            Preview {
                found: found.into(),
                asked,
                from_folders,
                added,
                folders,
            }
        };
        // This drops the task before, and its result with it.
        self.working = cx.spawn(async move |this, cx| {
            let preview = cx.background_executor().spawn(working).await;
            let _ = this.update(cx, |this, cx| {
                this.preview = Some(preview);
                cx.notify();
            });
        });
    }

    fn can_import(&self, cx: &Context<Self>) -> bool {
        let named = match self.destination(cx) {
            Destination::Named { name, .. } => !name.is_empty(),
            Destination::Folder(_) => true,
        };
        named && (self.preview.as_ref()).is_some_and(|preview| preview.added.sessions > 0)
    }

    fn accept(&mut self, cx: &mut Context<Self>) {
        if !self.can_import(cx) {
            return;
        }
        let Some(preview) = self.preview.take() else {
            return;
        };
        let (found, to) = (preview.found, self.destination(cx));
        let place = to.clone();
        let change = move |all: &mut Sessions| {
            all.import(&found.sessions, &to);
        };
        saved::change(change, cx);
        let folder = match place {
            Destination::Folder(id) => id,
            Destination::Named { name, .. } => top_folder(cx.global::<Saved>().sessions(), &name),
        };
        cx.emit(ImportEvent::Imported { folder });
    }

    fn key_down(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        match event.keystroke.key.as_str() {
            "escape" => cx.emit(ImportEvent::Dismiss),
            // In the text field, it has its own event.
            "enter" if self.focus.is_focused(window) => self.accept(cx),
            _ => return,
        }
        cx.stop_propagation();
    }

    fn column_rows(
        &self,
        table: &Arc<Table>,
        columns: &Columns,
        cx: &mut Context<Self>,
    ) -> Vec<Div> {
        let name = |place: usize| match table.header[place].as_str() {
            "" => format!("Column {}", place + 1),
            name => name.to_owned(),
        };
        let rows = COLUMNS.into_iter().map(|(column, label)| {
            let chosen = columns.get(column);
            let names: Vec<_> = (0..table.header.len()).map(name).collect();
            // What the column holds, to see whether it is the right one.
            let example = chosen.and_then(|place| {
                let mut cells = table.rows.iter().filter_map(|row| row.get(place));
                cells.find(|cell| !cell.is_empty())
            });
            let this = cx.weak_entity();
            let button = Button::new(label)
                .label(chosen.map_or_else(|| "None".into(), name))
                .dropdown_caret(true)
                .xsmall()
                .h(px(22.))
                .px_2()
                .accessibility_label(label)
                .dropdown_menu(move |menu, _, _| {
                    let item = |label: String, place: Option<usize>| {
                        let this = this.clone();
                        PopupMenuItem::new(label).on_click(move |_, _, cx| {
                            // This fails when the panel has closed.
                            let _ = this.update(cx, |this, cx| {
                                if let File::Table(_, columns) = &mut this.file {
                                    columns.set(column, place);
                                    this.update_preview(cx);
                                }
                            });
                        })
                    };
                    let menu = menu.scrollable(true).max_h(px(320.));
                    (names.iter().enumerate()).fold(
                        menu.item(item("None".into(), None)),
                        |menu, (place, name)| menu.item(item(name.clone(), Some(place))),
                    )
                });
            let example = example.map(|example| {
                // A long text would take long to lay out, and only its start fits.
                let start: String = example.chars().take(80).collect();
                hint(start, cx).flex_1().truncate()
            });
            row(label, cx).child(button).children(example)
        });
        rows.collect()
    }

    fn place_rows(&self, cx: &mut Context<Self>) -> Vec<Div> {
        const NEW: &str = "New folder";
        const TOP: &str = "Top level";
        let sessions = cx.global::<Saved>().sessions().clone();
        let label = match &self.place {
            None => NEW.into(),
            Some(Destination::Folder(Some(id))) => sessions.path(id).join(" / "),
            Some(_) => TOP.into(),
        };
        let this = cx.weak_entity();
        let button = Button::new("place")
            .label(label)
            .dropdown_caret(true)
            .xsmall()
            .h(px(22.))
            .px_2()
            .accessibility_label("Import into")
            .dropdown_menu(move |menu, _, cx| {
                let item = |label: String, place: Option<Destination>| {
                    let this = this.clone();
                    PopupMenuItem::new(label).on_click(move |_, _, cx| {
                        let _ = this.update(cx, |this, cx| {
                            this.place = place.clone();
                            this.update_preview(cx);
                        });
                    })
                };
                let menu = (menu.scrollable(true).max_h(px(320.)))
                    .item(item(NEW.into(), None))
                    .item(item(TOP.into(), Some(Destination::Folder(None))));
                let folders = folder_paths(cx.global::<Saved>().sessions());
                folders.into_iter().fold(menu, |menu, (path, id)| {
                    menu.item(item(path, Some(Destination::Folder(Some(id)))))
                })
            });
        let mut rows = vec![row("Import into", cx).child(button)];
        if self.place.is_none() {
            let name = row("Folder name", cx).child(small_input(&self.new_folder, "Folder name"));
            rows.push(name);
            let name = self.new_folder.read(cx).value();
            if top_folder(&sessions, name.trim()).is_some() {
                let text = "This folder is there already. New sessions are added to it.";
                rows.push(row("", cx).child(hint(text, cx)));
            }
        }
        rows
    }

    fn preview(&self, preview: &Preview, cx: &mut Context<Self>) -> Div {
        let Preview {
            found,
            asked,
            from_folders,
            added,
            folders,
        } = preview;
        let theme = cx.theme();
        let quiet = theme.muted_foreground;
        let summary = match added.folders {
            0 => format!("{} to add", count(added.sessions, "session")),
            new => format!(
                "{} to add, and {}",
                count(added.sessions, "session"),
                count(new, "new folder")
            ),
        };
        let more = folders.len().saturating_sub(MOST_FOLDERS);
        let lines = folders.iter().take(MOST_FOLDERS).map(|(path, sessions)| {
            let path = match path.as_str() {
                "" => div().text_color(quiet).child("Not in a folder"),
                path => div().child(path.to_owned()),
            };
            div()
                .flex()
                .justify_between()
                .gap_2()
                .child(path.min_w_0().truncate())
                .child(div().text_color(quiet).child(sessions.to_string()))
        });
        let list = div()
            .id("import-folders")
            .max_h(px(140.))
            .overflow_y_scroll()
            .px_2()
            .py_1()
            .border_1()
            .border_color(theme.border)
            .children(lines)
            .when(more > 0, |list| {
                let more = format!("and {}", count(more, "more folder"));
                list.child(div().text_color(quiet).child(more))
            });

        let credentials = (!asked.saved.is_empty()).then(|| {
            let names: Vec<_> = asked.saved.iter().map(String::as_str).collect();
            let label = format!(
                "Log in with the credentials saved here: {}",
                names.join(", ")
            );
            Checkbox::new("use-credentials")
                .xsmall()
                .label(label)
                .checked(self.use_credentials)
                .on_click(cx.listener(|this, checked: &bool, _, cx| {
                    this.use_credentials = *checked;
                    this.update_preview(cx);
                }))
        });
        let mut notes = vec![];
        if added.duplicates > 0 {
            let duplicates = count(added.duplicates, "session");
            notes.push(format!("Skipped, already there: {duplicates}."));
        }
        for (why, names) in &found.skipped {
            let more = names.len().saturating_sub(MOST_NAMES);
            let mut list = names[..names.len() - more].join(", ");
            if more > 0 {
                list = format!("{list} and {more} more");
            }
            notes.push(format!("Skipped, {why}: {list}."));
        }
        if !from_folders.is_empty() {
            let names = from_folders.join(", ");
            notes.push(format!(
                "Sessions in folders that are here already log in with their credentials: {names}."
            ));
        }
        if !asked.missing.is_empty() {
            let names: Vec<_> = asked.missing.iter().map(String::as_str).collect();
            let names = names.join(", ");
            notes.push(format!(
                "Credentials that aren't saved here under that name: {names}."
            ));
        }
        if !found.left_out.is_empty() {
            let names: Vec<_> = found.left_out.iter().map(String::as_str).collect();
            let names = names.join(", ");
            notes.push(format!(
                "Not imported, because Sabot has no place for it: {names}."
            ));
        }
        notes.push(match found.passwords {
            0 => "Passwords are never imported.".into(),
            1 => "Passwords are never imported. 1 session has one in this file.".into(),
            number => {
                format!("Passwords are never imported. {number} sessions have one in this file.")
            }
        });
        div()
            .flex()
            .flex_col()
            .gap_2()
            .child(div().font_weight(FontWeight::SEMIBOLD).child(summary))
            .when(!folders.is_empty(), |preview| preview.child(list))
            .children(credentials)
            .child(
                div()
                    .id("import-notes")
                    .max_h(px(140.))
                    .overflow_y_scroll()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .children(notes.into_iter().map(|note| hint(note, cx))),
            )
    }
}

/// Such as "1 session" or "12 sessions".
fn count(number: usize, what: &str) -> String {
    let plural = if number == 1 { "" } else { "s" };
    format!("{number} {what}{plural}")
}

fn top_folder(sessions: &Sessions, name: &str) -> Option<String> {
    let mut folders = sessions.folders.iter();
    let folder = folders.find(|folder| folder.parent.is_none() && folder.name == name)?;
    Some(folder.id.clone())
}

fn folders(sessions: &Sessions) -> Vec<(String, usize)> {
    let mut counts = std::collections::HashMap::<_, usize>::new();
    for session in &sessions.sessions {
        *counts.entry(session.folder.as_deref()).or_default() += 1;
    }
    let outside = counts.get(&None).map(|count| (String::new(), *count));
    let inside = folder_paths(sessions)
        .into_iter()
        .filter_map(|(path, id)| Some((path, *counts.get(&Some(id.as_str()))?)));
    outside.into_iter().chain(inside).collect()
}

impl Render for ImportPanel {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let mut rows = vec![];
        match &self.file {
            File::Reading => rows.push(hint("Reading the file", cx)),
            File::Failed(error) => {
                rows.push(div().text_color(cx.theme().danger).child(error.clone()));
            }
            File::Sessions(_) => rows.extend(self.place_rows(cx)),
            File::Table(table, columns) => {
                let (table, columns) = (table.clone(), *columns);
                rows.push(hint("Which column of the file has what:", cx));
                rows.extend(self.column_rows(&table, &columns, cx));
                if columns.get(Column::Address).is_none() {
                    let text = "Choose the column that has the addresses.";
                    rows.push(div().text_color(cx.theme().danger).child(text));
                }
                rows.extend(self.place_rows(cx));
            }
        }
        rows.extend(
            self.preview
                .as_ref()
                .map(|preview| self.preview(preview, cx)),
        );
        let failed = matches!(self.file, File::Failed(_));
        let import = (!failed).then(|| {
            small_button("import", "Import")
                .primary()
                .disabled(!self.can_import(cx))
                .on_click(cx.listener(|this, _, _, cx| this.accept(cx)))
        });
        let close = if failed { "Close" } else { "Cancel" };
        let close = small_button("close-import", close)
            .on_click(cx.listener(|_, _, _, cx| cx.emit(ImportEvent::Dismiss)));
        let theme = cx.theme();
        let heading = div()
            .flex()
            .items_center()
            .gap_2()
            .child(
                div()
                    .font_weight(FontWeight::SEMIBOLD)
                    .child("Import sessions"),
            )
            .child(hint(self.file_name.clone(), cx).truncate());
        div()
            .track_focus(&self.focus)
            .occlude()
            .on_key_down(cx.listener(Self::key_down))
            .w(px(460.))
            .flex()
            .flex_col()
            .gap_2()
            .p_3()
            .bg(theme.popover)
            .text_color(theme.foreground)
            .text_size(TEXT_SIZE)
            .border_1()
            .border_t_0()
            .border_color(theme.window_border)
            .rounded_b(px(4.))
            .child(heading)
            .children(rows)
            .child(div().flex().gap_2().pt_1().children(import).child(close))
    }
}
