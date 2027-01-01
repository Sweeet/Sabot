//! The bar under the terminals, with a button for each saved command of a set.

use std::rc::Rc;

use gpui::{
    Anchor, AnyElement, App, AppContext as _, ClickEvent, Context, DismissEvent, Div, Entity,
    FocusHandle, Focusable as _, FontWeight, InteractiveElement as _, IntoElement, MouseButton,
    ParentElement as _, Pixels, Render, SharedString, Stateful, StatefulInteractiveElement as _,
    Styled as _, Subscription, WeakEntity, Window, anchored, deferred, div,
    prelude::FluentBuilder as _, px,
};
use gpui_kit::component::{
    ActiveTheme as _, Icon, IconName,
    menu::{ContextMenuExt as _, PopupMenu, PopupMenuItem},
    tooltip::Tooltip,
};
use settings::{ButtonList, ButtonPlace, ButtonSet, Mark, SavedCommand, SetButton};

use crate::button_form::EditButton;
use crate::findable::Findable as _;
use crate::library;
use crate::mark;
use crate::theme::TEXT_SIZE;
use crate::window_state;
use crate::workspace::Workspace;

const ROW: Pixels = px(24.);
const BUTTON: Pixels = px(20.);
pub const MOST_ROWS: u8 = 3;
/// Of a button's name, so that one long name doesn't fill the bar.
const WIDEST: Pixels = px(180.);

/// How high the bar is.
pub fn height(cx: &App) -> Pixels {
    px(28.) + ROW * f32::from(rows(cx) - 1)
}

fn rows(cx: &App) -> u8 {
    window_state::get(cx).button_rows.clamp(1, MOST_ROWS)
}

pub struct ButtonBar {
    workspace: WeakEntity<Workspace>,
    open: Option<Open>,
    /// What was open when the mouse went down, which closed it. The click must not open it again.
    pressed: Option<Opener>,
    /// The button that was right-clicked last, until the mouse comes back to it. Its tooltip would
    /// cover the menu.
    menu_button: Option<usize>,
}

/// What opens a menu.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Opener {
    /// The name of the set.
    Sets,
    /// The list at this place.
    List(usize),
}

struct Open {
    from: Opener,
    menu: Entity<PopupMenu>,
    _dismissed: Subscription,
}

/// A button on its way to another place. Dropping it on another set adds it there too.
#[derive(Clone)]
pub struct DraggedButton {
    /// The ID of its set, and its place there.
    pub from: Option<(String, ButtonPlace)>,
    pub button: SetButton,
    pub name: SharedString,
}

impl DraggedButton {
    /// Puts it in front of what is at a place.
    pub fn drop_on(&self, set: &str, place: ButtonPlace, cx: &mut App) {
        let (dragged, id) = (self.clone(), set.to_owned());
        let change = move |all: &mut settings::Library| {
            all.change_set(&id, |set| match &dragged.from {
                Some((from, old)) if *from == id => {
                    set.move_button(*old, place);
                }
                _ => {
                    set.insert(dragged.button.clone(), place);
                }
            });
        };
        library::change(change, cx);
    }

    /// Where it goes when it is dropped on a button: into a list, and otherwise in front of it.
    pub fn place_on(&self, button: &SetButton, place: ButtonPlace) -> ButtonPlace {
        match (button, &self.button) {
            (SetButton::List(list), SetButton::Command(_)) => ButtonPlace {
                list: Some(place.index),
                index: list.commands.len(),
            },
            _ => place,
        }
    }
}

impl Render for DraggedButton {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        div()
            .px_2()
            .py_0p5()
            .text_size(TEXT_SIZE)
            .text_color(theme.foreground)
            .bg(theme.button_hover)
            .border_1()
            .border_color(theme.border)
            .child(self.name.clone())
    }
}

/// The color mark of a button. Without a color it takes no room.
pub fn color_mark(color: Mark) -> Option<Div> {
    let mark = div().flex_none().w(px(3.)).h(px(10.)).rounded(px(1.));
    mark::shown(Some(color)).map(|color| mark.bg(mark::color(color)))
}

impl ButtonBar {
    pub fn new(workspace: WeakEntity<Workspace>) -> Self {
        Self {
            workspace,
            open: None,
            pressed: None,
            menu_button: None,
        }
    }

    fn open(
        &mut self,
        from: Opener,
        window: &mut Window,
        cx: &mut Context<Self>,
        fill: impl FnOnce(PopupMenu, &mut Window, &mut Context<PopupMenu>) -> PopupMenu + 'static,
    ) {
        if self.pressed.take() == Some(from) {
            return;
        }
        let before: Option<FocusHandle> = window.focused(cx);
        let menu = PopupMenu::build(window, cx, move |menu, window, cx| {
            let menu = match before {
                // It gets the keyboard back.
                Some(before) => menu.action_context(before),
                None => menu,
            };
            fill(menu, window, cx)
        });
        let dismissed = cx.subscribe(&menu, |this, menu, _: &DismissEvent, cx| {
            if this.open.as_ref().is_some_and(|open| open.menu == menu) {
                this.open = None;
                cx.notify();
            }
        });
        menu.focus_handle(cx).focus(window, cx);
        self.open = Some(Open {
            from,
            menu,
            _dismissed: dismissed,
        });
        cx.notify();
    }

    fn is_open(&self, from: Opener) -> bool {
        self.open.as_ref().is_some_and(|open| open.from == from)
    }

    /// The menu that this opened, above it.
    fn menu_above(&self, from: Opener) -> Option<impl IntoElement + use<>> {
        let open = self.open.as_ref().filter(|open| open.from == from)?;
        let menu = anchored()
            .anchor(Anchor::BottomLeft)
            .snap_to_window_with_margin(px(8.))
            .child(div().occlude().pb(px(4.)).child(open.menu.clone()));
        let menu = div().absolute().top_0().left_0().child(menu);
        Some(deferred(menu).with_priority(1))
    }

    /// Something that opens a menu with a click.
    fn opener(
        &self,
        id: SharedString,
        from: Opener,
        cx: &mut Context<Self>,
        open: impl Fn(&mut Self, &mut Window, &mut Context<Self>) + 'static,
    ) -> Stateful<Div> {
        div()
            .id(id.clone())
            .relative()
            .findable(move || id.to_string())
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, _, _, _| {
                    this.pressed = this.is_open(from).then_some(from);
                }),
            )
            .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| open(this, window, cx)))
            .children(self.menu_above(from))
    }

    fn sets(&self, set: Option<&ButtonSet>, cx: &mut Context<Self>) -> Stateful<Div> {
        let name = set.map_or("No buttons".into(), |set| set.name.clone());
        let hover = cx.theme().button_hover;
        let quiet = cx.theme().muted_foreground;
        let workspace = self.workspace.clone();
        self.opener(
            "button-sets".into(),
            Opener::Sets,
            cx,
            move |this, window, cx| {
                let workspace = workspace.clone();
                this.open(Opener::Sets, window, cx, move |menu, window, cx| {
                    set_menu(menu, &workspace, window, cx)
                });
            },
        )
        .flex()
        .flex_none()
        .items_center()
        .gap_1p5()
        .h(BUTTON)
        .px_1p5()
        .rounded(px(3.))
        .hover(|style| style.bg(hover))
        .when(self.is_open(Opener::Sets), |name| name.bg(hover))
        .child(
            div()
                .max_w(WIDEST)
                .truncate()
                .font_weight(FontWeight::SEMIBOLD)
                .child(name),
        )
        .child(
            Icon::new(IconName::ChevronUp)
                .size(px(11.))
                .text_color(quiet),
        )
    }

    fn button(
        &self,
        index: usize,
        button: &SetButton,
        set: &ButtonSet,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let all = library::get(cx).clone();
        let place = ButtonPlace::top(index);
        let (name, color, enabled) = match button {
            SetButton::List(list) => (list.name.clone(), list.color, true),
            SetButton::Command(id) => {
                let command = all.command(id)?;
                let workspace = self.workspace.upgrade()?;
                let enabled = workspace.read(cx).can_run(command, window, cx);
                (library::name(command), command.color, enabled)
            }
        };
        let has_menu = self.menu_button == Some(index);
        let is_open = self.is_open(Opener::List(index));
        let id = SharedString::from(format!("button {name}"));
        let theme = cx.theme();
        let (usual, hover, open) = (theme.button, theme.button_hover, gpui::rgb(0x4c5470));
        let (quiet, accent) = (theme.muted_foreground, theme.ring);
        let dragged = DraggedButton {
            from: Some((set.id.clone(), place)),
            button: button.clone(),
            name: name.clone().into(),
        };
        let base = match button {
            SetButton::List(list) => {
                let (workspace, list) = (self.workspace.clone(), list.clone());
                self.opener(id, Opener::List(index), cx, move |this, window, cx| {
                    let (workspace, list) = (workspace.clone(), list.clone());
                    this.open(Opener::List(index), window, cx, move |menu, window, cx| {
                        list_menu(menu, &list, &workspace, window, cx)
                    });
                })
            }
            SetButton::Command(command) => {
                let about = all.command(command).map(library::describe);
                let command = command.clone();
                div()
                    .id(id.clone())
                    .relative()
                    .findable(move || id.to_string())
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.run(&command, window, cx);
                    }))
                    .on_mouse_down(
                        MouseButton::Right,
                        cx.listener(move |this, _, _, cx| {
                            this.menu_button = Some(index);
                            cx.notify();
                        }),
                    )
                    .on_hover(cx.listener(|this, hovered: &bool, _, cx| {
                        if *hovered && this.menu_button.take().is_some() {
                            cx.notify();
                        }
                    }))
                    .when_some(about.filter(|_| !has_menu), |button, about| {
                        button.tooltip(move |window, cx| {
                            Tooltip::new(about.clone()).build(window, cx)
                        })
                    })
            }
        };
        let (menu_set, workspace) = (set.clone(), self.workspace.clone());
        let (target, target_button) = (set.id.clone(), button.clone());
        let is_list = matches!(button, SetButton::List(_));
        let button = base
            .flex()
            .flex_none()
            .items_center()
            .gap_1p5()
            .h(BUTTON)
            .px_2()
            .rounded(px(3.))
            .bg(if is_open { open.into() } else { usual })
            .border_l_2()
            .border_color(gpui::transparent_black())
            .when(enabled, |button| button.hover(|style| style.bg(hover)))
            .when(!enabled, |button| button.opacity(0.5))
            .children(color_mark(color))
            .child(div().max_w(WIDEST).truncate().child(name))
            .when(is_list, |button| {
                button.child(
                    Icon::new(IconName::ChevronUp)
                        .size(px(11.))
                        .text_color(quiet),
                )
            })
            .when(!window_state::get(cx).locked, |button| {
                button.on_drag(dragged, |dragged, _, _, cx| cx.new(|_| dragged.clone()))
            })
            .drag_over::<DraggedButton>(move |style, _, _, _| style.border_color(accent))
            .on_drop(cx.listener(move |_, dragged: &DraggedButton, _, cx| {
                cx.stop_propagation();
                dragged.drop_on(&target, dragged.place_on(&target_button, place), cx);
            }))
            .context_menu(move |menu, _, _| button_menu(menu, &menu_set, place, &workspace));
        Some(button.into_any_element())
    }

    fn run(&self, command: &str, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(command) = library::get(cx).command(command).cloned() {
            run(&self.workspace, command, window, cx);
        }
    }
}

/// Runs a command in the terminal in use, once whatever started it is done.
fn run(
    workspace: &WeakEntity<Workspace>,
    command: SavedCommand,
    window: &mut Window,
    cx: &mut App,
) {
    let workspace = workspace.clone();
    // A menu gives the keyboard back first. Otherwise it would take it from a question.
    window.defer(cx, move |window, cx| {
        // This fails when the window has closed.
        let _ = workspace.update(cx, |workspace, cx| {
            workspace.run_command(&command, window, cx);
        });
    });
}

/// What a list holds.
fn list_menu(
    menu: PopupMenu,
    list: &ButtonList,
    workspace: &WeakEntity<Workspace>,
    window: &mut Window,
    cx: &mut Context<PopupMenu>,
) -> PopupMenu {
    let Some(open) = workspace.upgrade() else {
        return menu;
    };
    let all = library::get(cx).clone();
    let commands = list.commands.iter().filter_map(|id| all.command(id));
    let menu = commands.fold(menu.min_w(px(200.)), |menu, command| {
        let choice = open.read(cx).about_command(command, window, cx);
        let name = SharedString::from(library::name(command));
        let (color, label) = (command.color, name.clone());
        let hint = SharedString::from(choice.hint);
        let quiet = cx.theme().muted_foreground;
        let row = move |_: &mut Window, _: &mut App| {
            let hint = div()
                .max_w(px(280.))
                .truncate()
                .text_size(px(11.))
                .child(hint.clone());
            let room = div().flex_none().w(px(3.));
            div()
                .flex()
                .flex_1()
                .items_center()
                .gap_2()
                .child(color_mark(color).unwrap_or(room))
                .child(div().flex_1().whitespace_nowrap().child(name.clone()))
                .child(div().w(px(16.)))
                .child(hint.when(choice.enabled, |hint| hint.text_color(quiet)))
        };
        let (workspace, command) = (workspace.clone(), command.clone());
        let item = PopupMenuItem::element(row)
            .accessibility_label(label)
            .disabled(!choice.enabled)
            .on_click(move |_, window, cx| run(&workspace, command.clone(), window, cx));
        menu.item(item)
    });
    match list.commands.is_empty() {
        true => menu.item(PopupMenuItem::new("This list is empty").disabled(true)),
        false => menu,
    }
}

/// An item that does something with the workspace once the menu has given the keyboard back.
pub fn workspace_item(
    label: impl Into<SharedString>,
    workspace: &WeakEntity<Workspace>,
    act: impl Fn(&mut Workspace, &mut Window, &mut Context<Workspace>) + 'static,
) -> PopupMenuItem {
    let (workspace, act) = (workspace.clone(), Rc::new(act));
    PopupMenuItem::new(label).on_click(move |_, window, cx| {
        let (workspace, act) = (workspace.clone(), act.clone());
        window.defer(cx, move |window, cx| {
            // This fails when the window is closing.
            let _ = workspace.update(cx, |workspace, cx| act(workspace, window, cx));
        });
    })
}

fn set_menu(
    menu: PopupMenu,
    workspace: &WeakEntity<Workspace>,
    window: &mut Window,
    cx: &mut Context<PopupMenu>,
) -> PopupMenu {
    let Some(open) = workspace.upgrade() else {
        return menu;
    };
    let open = open.read(cx);
    let shown = open.button_set(cx).map(|set| set.id.clone());
    let (can_pick, follows) = (
        open.can_pick_set(cx),
        window_state::get(cx).kept_button_set.is_none(),
    );
    let all = library::get(cx).clone();
    let menu = all.sets.iter().fold(menu, |menu, set| {
        let id = set.id.clone();
        let item = workspace_item(set.name.clone(), workspace, move |workspace, _, cx| {
            workspace.pick_button_set(&id, cx);
        });
        let item = item.checked(shown.as_ref() == Some(&set.id));
        menu.item(item.disabled(!can_pick))
    });
    let rows = workspace.clone();
    menu.separator()
        .item(
            workspace_item("Follow the terminal", workspace, |workspace, _, cx| {
                workspace.toggle_follow(cx);
            })
            .checked(follows),
        )
        .submenu("Rows", window, cx, move |menu, _, cx| {
            (1..=MOST_ROWS).fold(menu, |menu, number| {
                let item = workspace_item(number.to_string(), &rows, move |_, _, cx| {
                    window_state::change(|state| state.button_rows = number, cx);
                });
                menu.item(item.checked(self::rows(cx) == number))
            })
        })
        .separator()
        .when_some(shown, |menu, set| {
            menu.item(workspace_item(
                "New button…",
                workspace,
                move |workspace, window, cx| {
                    let into = Some((set.clone(), ButtonPlace::top(usize::MAX)));
                    workspace.edit_button(EditButton::Command { id: None, into }, window, cx);
                },
            ))
        })
        .item(workspace_item(
            "Edit buttons…",
            workspace,
            |workspace, window, cx| {
                workspace.show_commands(window, cx);
            },
        ))
        .item(workspace_item(
            "New set…",
            workspace,
            |workspace, window, cx| {
                workspace.edit_button(
                    EditButton::Set {
                        id: None,
                        copy: None,
                    },
                    window,
                    cx,
                );
            },
        ))
}

/// Of a right click on a button or a list, here or in the sidebar.
pub fn button_menu(
    menu: PopupMenu,
    set: &ButtonSet,
    place: ButtonPlace,
    workspace: &WeakEntity<Workspace>,
) -> PopupMenu {
    let Some(button) = set.button(place) else {
        return menu;
    };
    let edit = match &button {
        SetButton::Command(id) => EditButton::Command {
            id: Some(id.clone()),
            into: None,
        },
        SetButton::List(_) => EditButton::List {
            set: set.id.clone(),
            index: Some(place.index),
        },
    };
    let after = ButtonPlace {
        index: place.index + 1,
        ..place
    };
    let new = |into: ButtonPlace| EditButton::Command {
        id: None,
        into: Some((set.id.clone(), into)),
    };
    let editing = |label: &'static str, what: EditButton| {
        workspace_item(label, workspace, move |workspace, window, cx| {
            workspace.edit_button(what.clone(), window, cx);
        })
    };
    let menu = menu.item(editing("Edit…", edit));
    let menu = match &button {
        SetButton::List(list) => {
            let inside = ButtonPlace {
                list: Some(place.index),
                index: list.commands.len(),
            };
            menu.item(editing("New command in this list…", new(inside)))
        }
        SetButton::Command(_) => menu,
    };
    let (id, name) = (set.id.clone(), &set.name);
    let remove = workspace_item(format!("Remove from {name}"), workspace, move |_, _, cx| {
        let (id, button) = (id.clone(), button.clone());
        let change = move |all: &mut settings::Library| {
            all.change_set(&id, |set| {
                // The file may have been edited meanwhile.
                if set.button(place).as_ref() == Some(&button) {
                    set.remove(place);
                }
            });
        };
        library::change(change, cx);
    });
    let list = EditButton::List {
        set: set.id.clone(),
        index: None,
    };
    menu.item(remove)
        .separator()
        .item(editing("New button after this…", new(after)))
        .item(editing("New list…", list))
}

impl Render for ButtonBar {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let set = self
            .workspace
            .upgrade()
            .and_then(|workspace| workspace.read(cx).button_set(cx).cloned());
        let buttons: Vec<_> = set
            .iter()
            .flat_map(|set| {
                set.buttons
                    .iter()
                    .enumerate()
                    .map(move |button| (set, button))
            })
            .filter_map(|(set, (index, button))| self.button(index, button, set, window, cx))
            .collect();
        let theme = cx.theme();
        let (quiet, accent) = (theme.muted_foreground, theme.ring);
        let (background, border) = (theme.background, theme.border);
        let several = rows(cx) > 1;
        let empty = set
            .as_ref()
            .is_some_and(|set| set.buttons.is_empty())
            .then(|| {
                div()
                    .h(BUTTON)
                    .flex()
                    .items_center()
                    .text_color(quiet)
                    .child("This set has no buttons yet. Drag commands here from the sidebar.")
            });
        let target = set.as_ref().map(|set| set.id.clone());
        div()
            .id("button-bar")
            .flex()
            .flex_none()
            .w_full()
            .h(height(cx))
            .pt(px(3.))
            .px_1()
            .gap_1()
            .bg(background)
            .border_t_1()
            .border_color(border)
            .text_size(TEXT_SIZE)
            // A press would otherwise take the keyboard from the terminal.
            .on_mouse_down(MouseButton::Left, |_, window, _| window.prevent_default())
            .child(self.sets(set.as_ref(), cx))
            .child(
                div()
                    .id("buttons")
                    .flex()
                    .flex_1()
                    .min_w_0()
                    .h_full()
                    .content_start()
                    .items_start()
                    .gap_1()
                    .map(|buttons| match several {
                        true => buttons.flex_wrap().overflow_y_scroll(),
                        false => buttons.overflow_x_scroll(),
                    })
                    .drag_over::<DraggedButton>(move |style, _, _, _| style.bg(accent.opacity(0.1)))
                    .when_some(target, |buttons, target| {
                        buttons.on_drop(cx.listener(move |_, dragged: &DraggedButton, _, cx| {
                            dragged.drop_on(&target, ButtonPlace::top(usize::MAX), cx);
                        }))
                    })
                    .children(buttons)
                    .children(empty),
            )
    }
}
