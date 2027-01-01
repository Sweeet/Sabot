//! The panels around the terminals, such as Sessions. Each folds away by a click on its heading.
//! `workspace/panels.rs` puts them at the edges of the window.

use gpui::{
    AnyElement, AnyView, App, Div, FontWeight, InteractiveElement as _, MouseButton,
    ParentElement as _, Pixels, Stateful, StatefulInteractiveElement as _, Styled as _, div,
    prelude::FluentBuilder as _, px,
};
use gpui_kit::component::{
    ActiveTheme as _, Icon, IconName,
    button::{Button, ButtonVariants as _},
};

use crate::findable::Findable as _;
use crate::window_state;

pub const HEADER_HEIGHT: Pixels = px(24.);
/// Its heading is in the list in `workspace/panels.rs`. The window's state knows it by that.
pub struct Section {
    /// On the right of the heading while the section is open. Make them with [`header_button`].
    pub buttons: Vec<AnyElement>,
    pub body: AnyView,
    /// Shares the free height with the other tall ones, instead of having a small fixed one.
    pub tall: bool,
}

pub fn is_open(name: &str, cx: &App) -> bool {
    let open = &window_state::get(cx).panels.open;
    open.iter().any(|open| open == name)
}

pub fn set_open(name: &'static str, open: bool, cx: &mut App) {
    window_state::change(
        |state| {
            state.panels.open.retain(|open| open != name);
            if open {
                state.panels.open.push(name.into());
            }
        },
        cx,
    );
}

/// `heading` adds to the part that folds the section.
pub fn header(
    name: &'static str,
    open: bool,
    buttons: Vec<AnyElement>,
    heading: impl FnOnce(Stateful<Div>) -> AnyElement,
    cx: &App,
) -> Div {
    let arrow = match open {
        true => IconName::ChevronDown,
        false => IconName::ChevronRight,
    };
    let quiet = cx.theme().muted_foreground;
    let folds = div()
        .id(name)
        .relative()
        .findable(|| format!("heading {name}"))
        .flex()
        .flex_1()
        .min_w_0()
        .h_full()
        .items_center()
        .gap_1()
        .pl_2()
        .font_weight(FontWeight::SEMIBOLD)
        .child(Icon::new(arrow).size(px(12.)).text_color(quiet))
        .child(name)
        .on_click(move |_, _, cx| set_open(name, !open, cx));
    div()
        .flex()
        .flex_none()
        .items_center()
        .h(HEADER_HEIGHT)
        .pr_1()
        .text_size(px(11.5))
        // A press would otherwise take the keyboard from the terminal.
        .on_mouse_down(MouseButton::Left, |_, window, _| window.prevent_default())
        .child(heading(folds))
        .when(open, |header| header.children(buttons))
}

pub fn header_button(id: &'static str, icon: IconName, name: &'static str) -> Button {
    Button::new(id)
        .icon(Icon::new(icon).size(px(14.)))
        .ghost()
        .size(px(20.))
        .tab_stop(false)
        .tooltip(name)
        .accessibility_label(name)
}
