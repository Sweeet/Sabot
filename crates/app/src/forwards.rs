//! Port forwards: the sidebar's section with those of the current tab, and the form that adds one.

use engine::{Forward, ForwardFrom, ForwardState, ForwardTarget, SessionForward};
use gpui::{
    AnyElement, App, AppContext as _, ClickEvent, ClipboardItem, Context, Entity, EventEmitter,
    FocusHandle, FontWeight, InteractiveElement as _, IntoElement, KeyDownEvent, MouseDownEvent,
    ParentElement as _, Pixels, Render, SharedString, StatefulInteractiveElement as _, Styled as _,
    Subscription, Window, div, prelude::FluentBuilder as _, px,
};
use gpui_kit::component::{
    ActiveTheme as _, Sizable as _,
    button::ButtonVariants as _,
    checkbox::Checkbox,
    input::{InputEvent, InputState},
    menu::{ContextMenuExt as _, PopupMenuItem},
    tooltip::Tooltip,
};
use settings::SavedForward;

use crate::panel::small_button;
use crate::quick_connect::{choice_button, hint, row, small_input};
use crate::session_view::SessionView;
use crate::theme::{self, TEXT_SIZE};
use crate::workspace::TITLE_BAR_HEIGHT;

const ROW_HEIGHT: Pixels = px(20.);

/// The ports that web pages usually have, and whether they are secure.
const WEB_PORTS: [(u16, bool); 8] = [
    (80, false),
    (8000, false),
    (8008, false),
    (8080, false),
    (8888, false),
    (443, true),
    (4443, true),
    (8443, true),
];

pub fn from_saved(saved: &SavedForward) -> Option<Forward> {
    Some(Forward {
        from: match saved.on_device {
            true => ForwardFrom::Device,
            false => ForwardFrom::Here,
        },
        port: saved.port.unwrap_or(0),
        shared: saved.shared,
        // The file was checked when it was read.
        target: saved.target.parse().ok()?,
    })
}

pub fn to_saved(forward: &Forward) -> SavedForward {
    SavedForward {
        on_device: forward.from == ForwardFrom::Device,
        shared: forward.shared,
        port: Some(forward.port).filter(|port| *port != 0),
        target: forward.target.to_string(),
    }
}

/// What to type into a program on this computer to get to the target.
fn address_here(known: &SessionForward) -> Option<String> {
    match (known.forward.from, &known.progress.state) {
        (ForwardFrom::Here, ForwardState::Listening { port }) => Some(format!("127.0.0.1:{port}")),
        _ => None,
    }
}

fn web_page(known: &SessionForward) -> Option<String> {
    let address = address_here(known)?;
    let target = known.forward.target.port;
    let (_, secure) = WEB_PORTS.iter().find(|(port, _)| *port == target)?;
    let scheme = if *secure { "https" } else { "http" };
    Some(format!("{scheme}://{address}/"))
}

/// The section's body.
pub struct ForwardList {
    /// The tab on screen, if it is an SSH session.
    shown: Option<Entity<SessionView>>,
}

impl ForwardList {
    /// The section's heading.
    pub const NAME: &str = "Port forwards";

    pub fn new() -> Self {
        Self { shown: None }
    }

    /// The workspace draws again whenever a tab changes, so this only has to be right by then.
    pub fn show(&mut self, view: Option<&Entity<SessionView>>, cx: &App) {
        self.shown = view.filter(|view| view.read(cx).can_forward()).cloned();
    }

    fn row(
        &self,
        view: &Entity<SessionView>,
        known: &SessionForward,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let (forward, progress) = (&known.forward, &known.progress);
        let theme = cx.theme();
        let (quiet, danger) = (theme.muted_foreground, theme.danger);
        let mark = div().flex_none().size(px(7.)).rounded_full();
        let hollow = |color| {
            let mark = div().flex_none().size(px(7.)).rounded_full();
            mark.border_1().border_color(color)
        };
        let port = match (&progress.state, forward.port) {
            (ForwardState::Listening { port }, _) => port.to_string(),
            (_, 0) => "any".into(),
            (_, port) => port.to_string(),
        };
        let (mark, state) = match &progress.state {
            ForwardState::Waiting => (hollow(quiet), "starts when the session connects"),
            ForwardState::Starting => (hollow(theme::YELLOW.into()), "starting"),
            ForwardState::Listening { .. } => (mark.bg(theme::GREEN), "ready"),
            ForwardState::Failed(_) => (hollow(danger), "failed"),
        };
        let (side, arrow) = match forward.from {
            ForwardFrom::Here => ("this computer", "→"),
            ForwardFrom::Device => ("the device", "←"),
        };
        let target = forward.target.to_string();
        let count = match progress.connections {
            0 => String::new(),
            count => count.to_string(),
        };
        let connections = match progress.connections {
            1 => "1 connection".into(),
            count => format!("{count} connections"),
        };
        let shared = if forward.shared {
            ", open to other computers"
        } else {
            ""
        };
        let tooltip = SharedString::from(format!(
            "Port {port} on {side}{shared}, to {target}: {state}, {connections}"
        ));
        let problem = match &progress.state {
            ForwardState::Failed(why) => Some(why.clone()),
            _ => progress.problem.clone(),
        };
        let page = web_page(known);
        let (menu_view, menu_known) = (view.downgrade(), known.clone());
        let line = div()
            .flex()
            .items_center()
            .gap_1p5()
            .h(ROW_HEIGHT)
            .child(mark)
            .child(div().flex_none().child(port))
            .child(div().flex_none().text_color(quiet).child(arrow))
            .child(div().flex_1().min_w_0().truncate().child(target))
            .child(
                div()
                    .flex_none()
                    .text_size(px(10.5))
                    .text_color(quiet)
                    .child(count),
            );
        div()
            .id(("forward", known.id as usize))
            .w_full()
            .pl_2()
            .pr_3()
            .hover(|style| style.bg(gpui::white().opacity(0.05)))
            .child(line)
            .children(problem.map(|why| {
                div()
                    .pl(px(13.))
                    .pb_1()
                    .text_size(px(11.))
                    .text_color(danger)
                    .child(why)
            }))
            .tooltip(move |window, cx| Tooltip::new(tooltip.clone()).build(window, cx))
            .when_some(page, |row, page| {
                row.on_click(move |event: &ClickEvent, _, cx| {
                    if event.click_count() == 2 {
                        cx.open_url(&page);
                    }
                })
            })
            .context_menu(move |menu, _, _| {
                let (known, view) = (&menu_known, &menu_view);
                let act = |act: fn(&mut SessionView, u64, &mut Context<SessionView>)| {
                    let (view, id) = (view.clone(), known.id);
                    // This fails when the tab has closed.
                    move |_: &ClickEvent, _: &mut Window, cx: &mut App| {
                        let _ = view.update(cx, |view, cx| act(view, id, cx));
                    }
                };
                let page = web_page(known);
                let address = address_here(known);
                let failed = matches!(known.progress.state, ForwardState::Failed(_));
                let open = PopupMenuItem::new("Open in browser")
                    .disabled(page.is_none())
                    .on_click(move |_, _, cx| {
                        if let Some(page) = &page {
                            cx.open_url(page);
                        }
                    });
                let copy = PopupMenuItem::new("Copy address")
                    .disabled(address.is_none())
                    .on_click(move |_, _, cx| {
                        if let Some(address) = &address {
                            cx.write_to_clipboard(ClipboardItem::new_string(address.clone()));
                        }
                    });
                let again = PopupMenuItem::new("Try again")
                    .disabled(!failed)
                    .on_click(act(|view, id, _| view.restart_forward(id)));
                let remove = PopupMenuItem::new("Remove")
                    .on_click(act(|view, id, cx| view.remove_forward(id, cx)));
                menu.item(open)
                    .item(copy)
                    .separator()
                    .item(again)
                    .item(remove)
            })
            .into_any_element()
    }
}

impl Render for ForwardList {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let quiet = cx.theme().muted_foreground;
        let words = |text: &'static str| {
            let words = div().px_2().py_1().text_color(quiet).child(text);
            vec![words.into_any_element()]
        };
        let rows = match self.shown.clone() {
            None => words("Ports are forwarded through an SSH session. Open one first."),
            Some(view) => {
                let forwards = view.read(cx).forwards().clone();
                match forwards.is_empty() {
                    true => words("None in this tab. Use + to add one."),
                    false => (forwards.iter())
                        .map(|known| self.row(&view, known, cx))
                        .collect(),
                }
            }
        };
        div()
            .id("forwards")
            .size_full()
            .overflow_y_scroll()
            .children(rows)
    }
}

pub enum ForwardFormEvent {
    Add {
        forward: Forward,
        /// Save it with the session.
        keep: bool,
    },
    Dismiss,
}

impl EventEmitter<ForwardFormEvent> for ForwardForm {}

/// Asks for a new forward.
pub struct ForwardForm {
    /// The session that it goes through.
    name: SharedString,
    is_saved: bool,
    focus: FocusHandle,
    from: ForwardFrom,
    shared: bool,
    keep: bool,
    target: Entity<InputState>,
    port: Entity<InputState>,
    error: Option<SharedString>,
    _typed: [Subscription; 2],
}

impl ForwardForm {
    pub fn new(name: String, is_saved: bool, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let mut field = |placeholder: &'static str| {
            cx.new(|cx| InputState::new(window, cx).placeholder(placeholder))
        };
        let target = field("192.0.2.1:443 or https://192.0.2.1");
        let port = field("Any free port");
        let typed = [&target, &port].map(|input| {
            cx.subscribe(input, |this, _, event, cx| match event {
                InputEvent::PressEnter { .. } => this.accept(cx),
                InputEvent::Change => {
                    this.error = None;
                    cx.notify();
                }
                _ => {}
            })
        });
        target.update(cx, |input, cx| input.focus(window, cx));
        Self {
            name: name.into(),
            is_saved,
            focus: cx.focus_handle(),
            from: ForwardFrom::default(),
            shared: false,
            keep: false,
            target,
            port,
            error: None,
            _typed: typed,
        }
    }

    fn accept(&mut self, cx: &mut Context<Self>) {
        match self.forward(cx) {
            Ok(forward) => cx.emit(ForwardFormEvent::Add {
                forward,
                keep: self.keep,
            }),
            Err(error) => {
                self.error = Some(error.into());
                cx.notify();
            }
        }
    }

    fn forward(&self, cx: &App) -> Result<Forward, &'static str> {
        let target = read_target(&self.target.read(cx).value())
            .ok_or("The target is an address with a port, such as 192.0.2.1:443.")?;
        let port = self.port.read(cx).value();
        let port = match port.trim() {
            "" => 0,
            port => (port.parse().ok())
                .filter(|port| *port != 0)
                .ok_or("The port is a number from 1 to 65535.")?,
        };
        Ok(Forward {
            from: self.from,
            port,
            shared: self.shared,
            target,
        })
    }

    fn key_down(&mut self, event: &KeyDownEvent, _: &mut Window, cx: &mut Context<Self>) {
        if event.keystroke.key == "escape" {
            cx.emit(ForwardFormEvent::Dismiss);
            cx.stop_propagation();
        }
    }

    fn mouse_down_outside(
        &mut self,
        event: &MouseDownEvent,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // The title bar moves the window.
        if event.position.y > TITLE_BAR_HEIGHT {
            cx.emit(ForwardFormEvent::Dismiss);
        }
    }
}

/// Also takes the address of a web page, because that is what people have at hand.
fn read_target(text: &str) -> Option<ForwardTarget> {
    let text = text.trim();
    let (rest, usual) = match text.split_once("://") {
        Some((scheme, rest)) if scheme.eq_ignore_ascii_case("https") => (rest, 443),
        Some((scheme, rest)) if scheme.eq_ignore_ascii_case("http") => (rest, 80),
        Some(_) => return None,
        None => return text.parse().ok(),
    };
    let place = rest.split(['/', '?', '#']).next()?;
    let with_port = || format!("{place}:{usual}").parse().ok();
    place.parse().ok().or_else(with_port)
}

impl Render for ForwardForm {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let sides = [
            ("This computer", ForwardFrom::Here),
            ("The device", ForwardFrom::Device),
        ];
        let sides = sides.map(|(label, from)| {
            choice_button(label, label, from == self.from, cx).on_click(cx.listener(
                move |this, _, _, cx| {
                    this.from = from;
                    cx.notify();
                },
            ))
        });
        let explained = match self.from {
            ForwardFrom::Here => {
                "Programs on this computer connect to the port. The device takes them to the target."
            }
            ForwardFrom::Device => {
                "Programs on the device connect to the port. This computer takes them to the target."
            }
        };
        let check = |id, label: String, checked| {
            Checkbox::new(id)
                .label(label)
                .checked(checked)
                .xsmall()
                .text_size(TEXT_SIZE)
        };
        let shared = check(
            "forward-shared",
            "Other computers can use the port too".into(),
            self.shared,
        )
        .on_change(cx.listener(|this, checked, _, cx| {
            this.shared = *checked;
            cx.notify();
        }));
        let keep = self.is_saved.then(|| {
            let label = format!("Start it whenever {} connects", self.name);
            let keep = check("forward-keep", label, self.keep).on_change(cx.listener(
                |this, checked, _, cx| {
                    this.keep = *checked;
                    cx.notify();
                },
            ));
            row("", cx).child(keep)
        });
        let add = small_button("add-forward", "Add")
            .primary()
            .on_click(cx.listener(|this, _, _, cx| this.accept(cx)));
        let cancel = small_button("cancel-forward", "Cancel")
            .on_click(cx.listener(|_, _, _, cx| cx.emit(ForwardFormEvent::Dismiss)));
        let theme = cx.theme();
        let error = div()
            .flex_1()
            .min_w_0()
            .text_color(theme.danger)
            .children(self.error.clone());
        div()
            .id("forward-form")
            .track_focus(&self.focus)
            .occlude()
            .on_key_down(cx.listener(Self::key_down))
            .on_mouse_down_out(cx.listener(Self::mouse_down_outside))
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
            .child(
                div()
                    .font_weight(FontWeight::SEMIBOLD)
                    .truncate()
                    .child(format!("Forward a port through {}", self.name)),
            )
            .child(row("Target", cx).child(small_input(&self.target, "Target")))
            .child(row("Listen on", cx).child(div().flex().gap_1().children(sides)))
            .child(row("Port", cx).child(small_input(&self.port, "Port")))
            .child(row("", cx).child(hint(explained, cx)))
            .child(row("", cx).child(shared))
            .children(keep)
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(error)
                    .child(cancel)
                    .child(add),
            )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_web_page_is_a_target_too() {
        for (text, expected) in [
            (" 192.0.2.1:22 ", "192.0.2.1:22"),
            ("https://192.0.2.1", "192.0.2.1:443"),
            ("HTTP://web.example/login?next=/a:b", "web.example:80"),
            ("https://[2001:db8::1]:8443/#top", "[2001:db8::1]:8443"),
            ("https://[2001:db8::1]/", "[2001:db8::1]:443"),
        ] {
            let target = read_target(text).unwrap();
            assert_eq!(target.to_string(), expected, "{text}");
        }
        for text in ["", "192.0.2.1", "ftp://192.0.2.1", "https://"] {
            assert_eq!(read_target(text), None, "{text:?}");
        }
    }

    #[test]
    fn forwards_are_saved_as_they_are() {
        for text in ["any to 192.0.2.1:443", "device shared 80 to [::1]:80"] {
            let saved: SavedForward = text.parse().unwrap();
            assert_eq!(to_saved(&from_saved(&saved).unwrap()), saved);
        }
    }
}
