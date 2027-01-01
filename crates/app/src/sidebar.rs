//! The sidebar's sections, such as Sessions. Each folds away by a click on its heading.

use gpui::{
    AnyElement, AnyView, App, Div, FontWeight, InteractiveElement as _, IntoElement as _,
    MouseButton, ParentElement as _, Pixels, StatefulInteractiveElement as _, Styled as _, div,
    prelude::FluentBuilder as _, px,
};
use gpui_kit::component::{
    ActiveTheme as _, Icon, IconName,
    button::{Button, ButtonVariants as _},
};

use crate::theme::{self, TEXT_SIZE};
use crate::window_state;

const HEADER_HEIGHT: Pixels = px(24.);
/// Of the open sections that aren't tall, except the first, which takes what is left.
const OTHER_SECTIONS_HEIGHT: Pixels = px(200.);

pub struct Section {
    /// The heading. The window's state knows the section by it too.
    pub name: &'static str,
    /// On the right of the heading while the section is open. Make them with [`header_button`].
    pub buttons: Vec<AnyElement>,
    pub body: AnyView,
    /// Shares the free height with the other tall ones, instead of having a small fixed one.
    pub tall: bool,
}

/// In the order from top to bottom. The first open one and the tall ones share the free height, so
/// that folded ones end up below them.
pub fn sidebar(sections: Vec<Section>, cx: &App) -> Div {
    let is_open = |section: &Section| is_open(section.name, cx);
    let first = sections.iter().position(is_open);
    let sections = sections.into_iter().enumerate().map(|(place, section)| {
        let (open, tall) = (is_open(&section), section.tall);
        let body = open.then(|| div().flex_1().min_h_0().child(section.body));
        let header = header(section.name, open, section.buttons, cx);
        div()
            .flex()
            .flex_col()
            .w_full()
            .map(|element| match open {
                true if tall || Some(place) == first => element.flex_1().min_h_0(),
                true => element.flex_none().h(OTHER_SECTIONS_HEIGHT),
                false => element.flex_none(),
            })
            .when(place > 0, |element| {
                element.border_t_1().border_color(cx.theme().border)
            })
            .child(header)
            .children(body)
            .into_any_element()
    });
    div()
        .size_full()
        .flex()
        .flex_col()
        .justify_end()
        .bg(theme::SIDEBAR)
        .text_size(TEXT_SIZE)
        .children(sections)
}

pub fn is_open(name: &str, cx: &App) -> bool {
    let open = &window_state::get(cx).open_sections;
    open.iter().any(|open| open == name)
}

pub fn set_open(name: &'static str, open: bool, cx: &mut App) {
    window_state::change(
        |state| {
            state.open_sections.retain(|open| open != name);
            if open {
                state.open_sections.push(name.into());
            }
        },
        cx,
    );
}

fn header(name: &'static str, open: bool, buttons: Vec<AnyElement>, cx: &App) -> Div {
    let arrow = match open {
        true => IconName::ChevronDown,
        false => IconName::ChevronRight,
    };
    let quiet = cx.theme().muted_foreground;
    let heading = div()
        .id(name)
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
        .child(heading)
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
