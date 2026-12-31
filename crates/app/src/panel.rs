//! The strip along the bottom of a terminal that says what its connection is doing.

use engine::KeyInfo;
use gpui::{
    App, Div, FontWeight, IntoElement, ParentElement as _, SharedString, Styled as _, div, px,
};
use gpui_kit::component::{ActiveTheme as _, Sizable as _, button::Button};

use crate::terminal_view::FONT;
use crate::theme::TEXT_SIZE;

/// A strip without a heading.
pub fn strip(cx: &App) -> Div {
    let theme = cx.theme();
    div()
        .w_full()
        .flex()
        .flex_col()
        .gap_1()
        .px_3()
        .py_2()
        .bg(theme.background)
        .border_t_1()
        .border_color(theme.border)
        .text_color(theme.foreground)
        .text_size(TEXT_SIZE)
}

pub fn panel(title: impl Into<SharedString>, cx: &App) -> Div {
    let title = div().font_weight(FontWeight::SEMIBOLD).child(title.into());
    strip(cx).child(title)
}

/// A key as a person compares it, in the terminal's font.
pub fn key_line(label: &'static str, key: &KeyInfo, cx: &App) -> impl IntoElement {
    let quiet = cx.theme().muted_foreground;
    div()
        .flex()
        .gap_2()
        .child(div().w(px(80.)).text_color(quiet).child(label))
        .child(div().font_family(FONT).child(key.fingerprint.clone()))
        .child(div().text_color(quiet).child(key.kind.clone()))
}

pub fn small_button(id: &'static str, label: &'static str) -> Button {
    Button::new(id).label(label).xsmall().h(px(22.)).px_2()
}
