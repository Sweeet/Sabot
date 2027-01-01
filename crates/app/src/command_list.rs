//! The command library in the sidebar: the button sets with their buttons, and the commands that
//! are on no button.

use std::collections::HashSet;
use std::ops::Range;

use gpui::{
    Anchor, AnyElement, App, AppContext as _, ClickEvent, Context, Entity, FocusHandle, FontWeight,
    InteractiveElement as _, IntoElement, KeyDownEvent, MouseButton, ParentElement as _, Pixels,
    Render, ScrollStrategy, SharedString, StatefulInteractiveElement as _, Styled as _,
    UniformListScrollHandle, WeakEntity, Window, div, prelude::FluentBuilder as _, px,
    uniform_list,
};
use gpui_kit::component::{
    ActiveTheme as _, Icon, IconName, Sizable as _,
    button::ButtonVariants as _,
    input::{Input, InputEvent, InputState},
    menu::{ContextMenuExt as _, DropdownMenu as _, PopupMenu, PopupMenuItem},
    tooltip::Tooltip,
};
use settings::{ButtonPlace, Mark, SavedCommand, SetButton};

use crate::button_bar::{DraggedButton, button_menu, color_mark, workspace_item};
use crate::button_form::EditButton;
use crate::findable::Findable as _;
use crate::library::{self, Library};
use crate::panel::small_button;
use crate::preferences;
use crate::sidebar::header_button;
use crate::theme::TEXT_SIZE;
use crate::workspace::Workspace;

const ROW_HEIGHT: Pixels = px(20.);

pub struct CommandList {
    workspace: WeakEntity<Workspace>,
    focus: FocusHandle,
    filter: Entity<InputState>,
    /// The IDs of the sets that are unfolded.
    open: HashSet<String>,
    rows: Vec<Row>,
    /// The row that the keys work on.
    selected: Option<What>,
    deleting: Option<Deleting>,
    /// The row whose menu was opened last, until the mouse comes back to it. Its tooltip would cover
    /// the menu.
    menu_row: Option<What>,
    scroll: UniformListScrollHandle,
}

#[derive(Clone)]
struct Row {
    what: What,
    name: SharedString,
    /// What is small on the right.
    about: SharedString,
    color: Mark,
    depth: u8,
    tooltip: Option<SharedString>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum What {
    /// By its ID.
    Set(String),
    /// A button in the set with this ID, and the command on it unless it is a list.
    Button(String, ButtonPlace, Option<String>),
    /// By its ID. It is on no button, or was looked for.
    Command(String),
    Heading,
}

impl What {
    fn command(&self) -> Option<&str> {
        match self {
            Self::Button(_, _, Some(id)) | Self::Command(id) => Some(id),
            _ => None,
        }
    }
}

/// Waits for the user to confirm, by ID.
enum Deleting {
    Command(String),
    Set(String),
}

impl CommandList {
    /// The section's heading.
    pub const NAME: &str = "Commands";

    pub fn new(
        workspace: WeakEntity<Workspace>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        cx.observe_global::<Library>(|this, cx| this.update_rows(cx))
            .detach();
        let filter = cx.new(|cx| InputState::new(window, cx).placeholder("Filter"));
        cx.subscribe_in(&filter, window, |this, _, event, window, cx| match event {
            InputEvent::Change => {
                this.selected = None;
                this.update_rows(cx);
            }
            // To the first match.
            InputEvent::PressEnter { .. } => {
                this.focus.focus(window, cx);
                this.go(0, cx);
            }
            _ => {}
        })
        .detach();
        let mut list = Self {
            workspace,
            focus: cx.focus_handle(),
            filter,
            open: HashSet::new(),
            rows: vec![],
            selected: None,
            deleting: None,
            menu_row: None,
            scroll: UniformListScrollHandle::new(),
        };
        list.update_rows(cx);
        list
    }

    /// Goes to a set and unfolds it.
    pub fn show(&mut self, set: Option<String>, window: &mut Window, cx: &mut Context<Self>) {
        self.filter
            .update(cx, |filter, cx| filter.set_value("", window, cx));
        self.focus.focus(window, cx);
        if let Some(set) = set {
            self.open.insert(set.clone());
            self.selected = Some(What::Set(set));
        }
        self.update_rows(cx);
        if let Some(place) = self.place() {
            self.scroll.scroll_to_item(place, ScrollStrategy::Top);
        }
    }

    fn update_rows(&mut self, cx: &mut Context<Self>) {
        let filter = self.filter.read(cx).value().trim().to_lowercase();
        self.rows = rows(library::get(cx), &filter, &self.open);
        if !self
            .rows
            .iter()
            .any(|row| Some(&row.what) == self.selected.as_ref())
        {
            self.selected = None;
        }
        cx.notify();
    }

    fn place(&self) -> Option<usize> {
        let selected = self.selected.as_ref()?;
        self.rows.iter().position(|row| row.what == *selected)
    }

    fn select(&mut self, what: What, cx: &mut Context<Self>) {
        self.selected = Some(what);
        cx.notify();
    }

    fn go(&mut self, place: usize, cx: &mut Context<Self>) {
        let place = place.min(self.rows.len().saturating_sub(1));
        if let Some(row) = self.rows.get(place) {
            self.select(row.what.clone(), cx);
            self.scroll_to_selected();
        }
    }

    fn scroll_to_selected(&self) {
        if let Some(place) = self.place() {
            self.scroll.scroll_to_item(place, ScrollStrategy::Nearest);
        }
    }

    fn fold(&mut self, set: &str, open: bool, cx: &mut Context<Self>) {
        match open {
            true => self.open.insert(set.into()),
            false => self.open.remove(set),
        };
        self.update_rows(cx);
    }

    fn workspace(
        &self,
        window: &mut Window,
        cx: &mut Context<Self>,
        act: impl FnOnce(&mut Workspace, &mut Window, &mut Context<Workspace>),
    ) {
        // This fails when the window is closing.
        let _ = (self.workspace).update(cx, |workspace, cx| act(workspace, window, cx));
    }

    /// Runs a command, and unfolds a set or folds it.
    fn open_row(&mut self, what: &What, window: &mut Window, cx: &mut Context<Self>) {
        match what {
            What::Set(id) => self.fold(id, !self.open.contains(id), cx),
            what => {
                let command = what.command().and_then(|id| library::get(cx).command(id));
                if let Some(command) = command.cloned() {
                    self.workspace(window, cx, |workspace, window, cx| {
                        workspace.run_command(&command, window, cx);
                    });
                }
            }
        }
    }

    fn edit(&mut self, what: &What, window: &mut Window, cx: &mut Context<Self>) {
        let edit = match what {
            What::Set(id) => EditButton::Set {
                id: Some(id.clone()),
                copy: None,
            },
            What::Button(set, place, None) => EditButton::List {
                set: set.clone(),
                index: Some(place.index),
            },
            What::Button(_, _, Some(id)) | What::Command(id) => EditButton::Command {
                id: Some(id.clone()),
                into: None,
            },
            What::Heading => return,
        };
        self.workspace(window, cx, |workspace, window, cx| {
            workspace.edit_button(edit, window, cx);
        });
    }

    /// A button only leaves its set. Everything else asks first.
    fn delete_row(&mut self, what: &What, window: &mut Window, cx: &mut Context<Self>) {
        match what {
            What::Button(set, place, _) => {
                let (set, place, after) = (set.clone(), *place, self.place());
                let button = library::get(cx).set(&set).and_then(|set| set.button(place));
                let change = move |all: &mut settings::Library| {
                    all.change_set(&set, |set| {
                        // The file may have been edited meanwhile.
                        if set.button(place) == button {
                            set.remove(place);
                        }
                    });
                };
                library::change(change, cx);
                self.update_rows(cx);
                // So that the arrow keys go on from here.
                if let Some(place) = after {
                    self.go(place, cx);
                }
            }
            What::Set(id) => self.ask_to_delete(Deleting::Set(id.clone()), window, cx),
            What::Command(id) => self.ask_to_delete(Deleting::Command(id.clone()), window, cx),
            What::Heading => {}
        }
    }

    fn ask_to_delete(&mut self, what: Deleting, window: &mut Window, cx: &mut Context<Self>) {
        self.deleting = Some(what);
        self.focus.focus(window, cx);
        cx.notify();
    }

    fn delete(&mut self, cx: &mut Context<Self>) {
        match self.deleting.take() {
            Some(Deleting::Command(id)) => {
                library::change(move |all| all.remove_command(&id), cx);
            }
            Some(Deleting::Set(id)) => library::change(move |all| all.remove_set(&id), cx),
            None => {}
        }
        cx.notify();
    }

    fn key_down(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let key = event.keystroke.key.as_str();
        let held = event.keystroke.modifiers;
        if held.control || held.alt || held.platform {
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
            match key {
                "escape" if self.filter.read(cx).value().is_empty() => self.leave(window, cx),
                "escape" => {
                    (self.filter).update(cx, |filter, cx| filter.set_value("", window, cx));
                    self.update_rows(cx);
                }
                // It was handled, and would now count as typing.
                "enter" => {}
                _ => return,
            }
            cx.stop_propagation();
            return;
        }
        let place = self.place();
        let selected = self.selected.clone();
        match (key, &selected) {
            ("down", _) => self.go(place.map_or(0, |place| place + 1), cx),
            ("up", _) => self.go(place.map_or(0, |place| place.saturating_sub(1)), cx),
            ("home", _) => self.go(0, cx),
            ("end", _) => self.go(usize::MAX, cx),
            ("escape", _) => self.leave(window, cx),
            ("enter", Some(what)) if !event.is_held => self.open_row(what, window, cx),
            ("f2", Some(what)) => self.edit(what, window, cx),
            ("delete", Some(what)) => self.delete_row(what, window, cx),
            ("right", Some(What::Set(id))) => self.fold(id, true, cx),
            ("left", Some(What::Set(id))) => self.fold(id, false, cx),
            ("left", Some(What::Button(set, ..))) => {
                self.select(What::Set(set.clone()), cx);
                self.scroll_to_selected();
            }
            _ => {
                // Typing anything else starts a new filter.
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

    /// Gives the keyboard back to the terminal.
    fn leave(&self, window: &mut Window, cx: &mut Context<Self>) {
        self.workspace(window, cx, |workspace, window, cx| {
            workspace.leave_commands(window, cx);
        });
    }

    /// For the section's heading.
    pub fn buttons(&self, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let add = header_button("new-command", IconName::Plus, "New command").on_click(
            cx.listener(|this, _, window, cx| {
                let into = this.place_after_selected();
                this.workspace(window, cx, |workspace, window, cx| {
                    workspace.edit_button(EditButton::Command { id: None, into }, window, cx);
                });
            }),
        );
        let workspace = self.workspace.clone();
        let more = header_button("more-commands", IconName::Ellipsis, "Button sets and file")
            .dropdown_menu_with_anchor(Anchor::TopRight, move |menu, _, cx| {
                let new =
                    workspace_item("New button set…", &workspace, |workspace, window, cx| {
                        let what = EditButton::Set {
                            id: None,
                            copy: None,
                        };
                        workspace.edit_button(what, window, cx);
                    });
                let file = PopupMenuItem::new("Open commands file")
                    .disabled(library::file(cx).is_none())
                    .on_click(|_, _, cx| preferences::open_commands_file(cx));
                menu.item(new).item(file)
            });
        vec![add.into_any_element(), more.into_any_element()]
    }

    /// Where a new command gets its button: after the selected one.
    fn place_after_selected(&self) -> Option<(String, ButtonPlace)> {
        match self.selected.as_ref()? {
            What::Set(id) => Some((id.clone(), ButtonPlace::top(usize::MAX))),
            What::Button(set, place, Some(_)) => {
                let index = place.index + 1;
                Some((set.clone(), ButtonPlace { index, ..*place }))
            }
            What::Button(set, place, None) => {
                let (list, index) = (Some(place.index), usize::MAX);
                Some((set.clone(), ButtonPlace { list, index }))
            }
            What::Command(_) | What::Heading => None,
        }
    }

    fn row(&self, place: usize, window: &Window, cx: &mut Context<Self>) -> AnyElement {
        let row = self.rows[place].clone();
        let theme = cx.theme();
        let (quiet, accent) = (theme.muted_foreground, theme.ring);
        let base = div()
            .flex()
            .items_center()
            .gap_1()
            .h(ROW_HEIGHT)
            .w_full()
            .pr_3()
            .pl(px(8. + 12. * f32::from(row.depth)));
        if row.what == What::Heading {
            let base = base.text_size(px(11.)).text_color(quiet);
            return base.child(row.name).into_any_element();
        }
        let selected = self.selected.as_ref() == Some(&row.what);
        let has_menu = self.menu_row.as_ref() == Some(&row.what);
        let all = library::get(cx).clone();
        let usable = match row.what.command().and_then(|id| all.command(id)) {
            Some(command) => (self.workspace.upgrade())
                .is_some_and(|workspace| workspace.read(cx).can_run(command, window, cx)),
            None => true,
        };
        let arrow = match &row.what {
            What::Set(id) if self.open.contains(id) => Some(IconName::ChevronDown),
            What::Set(_) => Some(IconName::ChevronRight),
            _ => None,
        };
        let sign = div()
            .flex()
            .flex_none()
            .justify_center()
            .w(px(12.))
            .children(arrow.map(|arrow| Icon::new(arrow).size(px(12.)).text_color(quiet)))
            .children(color_mark(row.color));
        let is_set = matches!(row.what, What::Set(_));
        let id = SharedString::from(format!("command-row {}", row.name));
        let (left, right, opened) = (row.what.clone(), row.what.clone(), row.what.clone());
        let element = base
            .id(("command-row", place))
            .relative()
            .findable(move || id.to_string())
            .when(selected, |element| element.bg(accent.opacity(0.2)))
            .when(!selected, |element| {
                element.hover(|style| style.bg(gpui::white().opacity(0.05)))
            })
            .child(sign)
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .when(is_set, |name| name.font_weight(FontWeight::SEMIBOLD))
                    .when(!usable, |name| name.text_color(quiet))
                    .child(row.name.clone()),
            )
            .child(
                div()
                    .flex_none()
                    .text_size(px(10.5))
                    .text_color(quiet)
                    .child(row.about.clone()),
            )
            .on_hover(cx.listener(|this, hovered: &bool, _, cx| {
                if *hovered && this.menu_row.take().is_some() {
                    cx.notify();
                }
            }))
            .when_some(
                row.tooltip.clone().filter(|_| !has_menu),
                |element, tooltip| {
                    element
                        .tooltip(move |window, cx| Tooltip::new(tooltip.clone()).build(window, cx))
                },
            )
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, _, _, cx| this.select(left.clone(), cx)),
            )
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(move |this, _, _, cx| {
                    this.menu_row = Some(right.clone());
                    this.select(right.clone(), cx);
                }),
            )
            .on_click(cx.listener(move |this, event: &ClickEvent, window, cx| {
                // A set opens at the first click, and a second one doesn't close it again.
                let wanted = if is_set { 1 } else { 2 };
                if event.click_count() == wanted {
                    this.open_row(&opened, window, cx);
                }
            }));
        let button = match &row.what {
            What::Button(set, place, _) => all.set(set).and_then(|set| set.button(*place)),
            What::Command(id) => Some(SetButton::Command(id.clone())),
            _ => None,
        };
        let element = element.when_some(button.clone(), |element, button| {
            let from = match &row.what {
                What::Button(set, place, _) => Some((set.clone(), *place)),
                _ => None,
            };
            let dragged = DraggedButton {
                from,
                button,
                name: row.name.clone(),
            };
            element.on_drag(dragged, |dragged, _, _, cx| cx.new(|_| dragged.clone()))
        });
        let target = match &row.what {
            What::Set(id) => Some((id.clone(), ButtonPlace::top(usize::MAX), None)),
            What::Button(set, place, _) => Some((set.clone(), *place, button)),
            _ => None,
        };
        let element = element.when_some(target, |element, (set, place, button)| {
            element
                .drag_over::<DraggedButton>(move |style, _, _, _| style.bg(accent.opacity(0.3)))
                .on_drop(cx.listener(move |_, dragged: &DraggedButton, _, cx| {
                    cx.stop_propagation();
                    let place = match &button {
                        Some(button) => dragged.place_on(button, place),
                        None => place,
                    };
                    dragged.drop_on(&set, place, cx);
                }))
        });
        let list = cx.weak_entity();
        let workspace = self.workspace.clone();
        element
            .context_menu(move |menu, window, cx| {
                row_menu(menu, &row.what, &workspace, &list, window, cx)
            })
            .into_any_element()
    }

    fn rows(
        &mut self,
        range: Range<usize>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        range.map(|place| self.row(place, window, cx)).collect()
    }

    fn confirmation(&self, cx: &mut Context<Self>) -> Option<impl IntoElement + use<>> {
        let all = library::get(cx);
        let question = match self.deleting.as_ref()? {
            Deleting::Command(id) => {
                let command = all.command(id)?;
                let sets: Vec<_> = (all.sets.iter().filter(|set| set.has(id)))
                    .map(|set| &*set.name)
                    .collect();
                let name = &command.name;
                match sets.is_empty() {
                    true => format!("Delete \"{name}\"?"),
                    false => format!(
                        "Delete \"{name}\"? Its buttons go too: {}.",
                        sets.join(", ")
                    ),
                }
            }
            Deleting::Set(id) => {
                let name = &all.set(id)?.name;
                format!("Delete the button set \"{name}\"? Its commands stay.")
            }
        };
        let delete = small_button("delete-command", "Delete")
            .danger()
            .on_click(cx.listener(|this, _, _, cx| this.delete(cx)));
        let cancel =
            small_button("keep-command", "Cancel").on_click(cx.listener(|this, _, _, cx| {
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
                .child(question)
                .child(div().flex().gap_2().child(delete).child(cancel)),
        )
    }
}

fn rows(all: &settings::Library, filter: &str, open: &HashSet<String>) -> Vec<Row> {
    let command_row = |command: &SavedCommand, what, depth| Row {
        what,
        name: library::name(command).into(),
        about: (command.key.as_ref())
            .map(library::key_label)
            .unwrap_or_default()
            .into(),
        color: command.color,
        depth,
        tooltip: Some(library::describe(command).into()),
    };
    let alone = |command: &SavedCommand| {
        let what = What::Command(command.id.clone());
        command_row(command, what, 0)
    };
    if !filter.is_empty() {
        let matches = |command: &&SavedCommand| {
            command.name.to_lowercase().contains(filter)
                || library::summary(command).to_lowercase().contains(filter)
        };
        // Many sets have a command with the same name.
        let found = |command: &SavedCommand| {
            let set = all.sets.iter().find(|set| set.has(&command.id));
            Row {
                about: set.map(|set| set.name.clone()).unwrap_or_default().into(),
                ..alone(command)
            }
        };
        return all.commands.iter().filter(matches).map(found).collect();
    }
    let mut rows = vec![];
    for set in &all.sets {
        rows.push(Row {
            what: What::Set(set.id.clone()),
            name: set.name.clone().into(),
            about: if set.default { "default" } else { "" }.into(),
            color: Mark::None,
            depth: 0,
            tooltip: None,
        });
        if !open.contains(&set.id) {
            continue;
        }
        let on_button = |id: &String, place, depth| {
            let what = What::Button(set.id.clone(), place, Some(id.clone()));
            Some(command_row(all.command(id)?, what, depth))
        };
        for (index, button) in set.buttons.iter().enumerate() {
            let place = ButtonPlace::top(index);
            let list = match button {
                SetButton::Command(id) => {
                    rows.extend(on_button(id, place, 1));
                    continue;
                }
                SetButton::List(list) => list,
            };
            rows.push(Row {
                what: What::Button(set.id.clone(), place, None),
                name: list.name.clone().into(),
                about: "list".into(),
                color: list.color,
                depth: 1,
                tooltip: None,
            });
            for (inside, id) in list.commands.iter().enumerate() {
                let place = ButtonPlace {
                    list: Some(index),
                    index: inside,
                };
                rows.extend(on_button(id, place, 2));
            }
        }
    }
    let mut left = all.without_button().map(alone).peekable();
    if left.peek().is_some() {
        rows.push(Row {
            what: What::Heading,
            name: "Not on a button".into(),
            about: SharedString::default(),
            color: Mark::None,
            depth: 0,
            tooltip: None,
        });
        rows.extend(left);
    }
    rows
}

/// An item that does something with the list once the menu has given the keyboard back.
fn list_item(
    label: impl Into<SharedString>,
    list: &WeakEntity<CommandList>,
    act: impl Fn(&mut CommandList, &mut Window, &mut Context<CommandList>) + Clone + 'static,
) -> PopupMenuItem {
    let list = list.clone();
    PopupMenuItem::new(label).on_click(move |_, window, cx| {
        let (list, act) = (list.clone(), act.clone());
        window.defer(cx, move |window, cx| {
            // This fails when the window is closing.
            let _ = list.update(cx, |list, cx| act(list, window, cx));
        });
    })
}

fn row_menu(
    menu: PopupMenu,
    what: &What,
    workspace: &WeakEntity<Workspace>,
    list: &WeakEntity<CommandList>,
    window: &mut Window,
    cx: &mut App,
) -> PopupMenu {
    let all = library::get(cx).clone();
    let editing = |label: &'static str, what: EditButton| {
        workspace_item(label, workspace, move |workspace, window, cx| {
            workspace.edit_button(what.clone(), window, cx);
        })
    };
    let command = what.command().and_then(|id| all.command(id)).cloned();
    let menu = match (&command, workspace.upgrade()) {
        (Some(command), Some(open)) => {
            let label = match command.does {
                settings::Does::Send { .. } => "Send",
                settings::Does::Action(_) => "Run",
            };
            let enabled = open.read(cx).can_run(command, window, cx);
            let command = command.clone();
            let run = workspace_item(label, workspace, move |workspace, window, cx| {
                workspace.run_command(&command, window, cx);
            });
            menu.item(run.disabled(!enabled)).separator()
        }
        _ => menu,
    };
    let delete = command.map(|command| {
        let label = match what {
            What::Command(_) => "Delete",
            _ => "Delete the command",
        };
        list_item(label, list, move |list, window, cx| {
            list.ask_to_delete(Deleting::Command(command.id.clone()), window, cx);
        })
    });
    match what {
        What::Button(set, place, _) => match all.set(set) {
            Some(set) => {
                let menu = button_menu(menu, set, *place, workspace);
                match delete {
                    Some(delete) => menu.separator().item(delete),
                    None => menu,
                }
            }
            None => menu,
        },
        What::Command(id) => menu
            .item(editing(
                "Edit…",
                EditButton::Command {
                    id: Some(id.clone()),
                    into: None,
                },
            ))
            .when_some(delete, |menu, delete| menu.item(delete)),
        What::Set(id) => {
            let into = Some((id.clone(), ButtonPlace::top(usize::MAX)));
            let is_default = all.set(id).is_some_and(|set| set.default);
            let (chosen, deleted) = (id.clone(), id.clone());
            let by_default = PopupMenuItem::new("Use by default")
                .checked(is_default)
                .on_click(move |_, _, cx| {
                    let chosen = chosen.clone();
                    library::change(move |all| all.use_by_default(&chosen), cx);
                });
            let rename = EditButton::Set {
                id: Some(id.clone()),
                copy: None,
            };
            let copy = EditButton::Set {
                id: None,
                copy: Some(id.clone()),
            };
            let new_list = EditButton::List {
                set: id.clone(),
                index: None,
            };
            menu.item(editing(
                "New button…",
                EditButton::Command { id: None, into },
            ))
            .item(editing("New list…", new_list))
            .separator()
            .item(editing("Rename…", rename))
            .item(by_default)
            .item(editing("Copy this set…", copy))
            .separator()
            .item(list_item("Delete", list, move |list, window, cx| {
                list.ask_to_delete(Deleting::Set(deleted.clone()), window, cx);
            }))
        }
        What::Heading => menu,
    }
}

impl Render for CommandList {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let list = uniform_list(
            "commands",
            self.rows.len(),
            cx.processor(|this, range, window, cx| this.rows(range, window, cx)),
        )
        .size_full()
        .track_scroll(&self.scroll);
        let quiet = cx.theme().muted_foreground;
        let empty = self.rows.is_empty().then(|| {
            let text = match self.filter.read(cx).value().trim().is_empty() {
                true => "No commands yet. Use + to add one.",
                false => "Nothing matches.",
            };
            div().px_2().py_1().text_color(quiet).child(text)
        });
        let filter = Input::new(&self.filter)
            .xsmall()
            .h(px(20.))
            .text_size(TEXT_SIZE)
            .aria_label("Filter commands");
        div()
            .size_full()
            .flex()
            .flex_col()
            .on_key_down(cx.listener(Self::key_down))
            .child(div().flex_none().px_2().pb_1().child(filter))
            .children(empty)
            .child(
                div()
                    .track_focus(&self.focus)
                    .flex_1()
                    .min_h_0()
                    .child(list),
            )
            .children(self.confirmation(cx))
    }
}
