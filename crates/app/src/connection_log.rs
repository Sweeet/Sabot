//! The steps of a connection, to see why it failed.

use std::sync::Arc;

use gpui::{
    App, ClipboardItem, InteractiveElement as _, IntoElement, ParentElement as _,
    StatefulInteractiveElement as _, Styled as _, div, px,
};
use gpui_kit::component::ActiveTheme as _;

use crate::panel::small_button;
use crate::terminal_view::FONT;

/// Tall enough for a whole login, and the terminal above it stays visible.
const MAX_HEIGHT: f32 = 260.;

/// The log with a button to copy it. Nothing if it is empty, as for a local shell.
pub fn view(log: &Arc<Vec<Arc<str>>>, cx: &App) -> Option<impl IntoElement> {
    if log.is_empty() {
        return None;
    }
    let lines = log.iter().map(|line| div().child(line.to_string()));
    let text = log.clone();
    let copy = small_button("copy-log", "Copy log").on_click(move |_, _, cx| {
        cx.write_to_clipboard(ClipboardItem::new_string(text.join("\n")));
    });
    Some(
        div()
            .flex()
            .flex_col()
            .gap_1()
            .child(
                div()
                    .id("connection-log")
                    .max_h(px(MAX_HEIGHT))
                    .overflow_y_scroll()
                    .font_family(FONT)
                    .text_color(cx.theme().muted_foreground)
                    .children(lines),
            )
            .child(div().flex().child(copy)),
    )
}
