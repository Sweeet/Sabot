//! The bar along the bottom of the window: what the terminal in use is connected to.

use std::time::Duration;

use gpui::{
    Context, Div, InteractiveElement as _, IntoElement as _, ParentElement as _, Pixels,
    StatefulInteractiveElement as _, Styled as _, Window, div, px,
};
use gpui_kit::assets::IconName;
use gpui_kit::component::{
    ActiveTheme as _, Icon,
    button::{Button, ButtonVariants as _},
};

use super::actions::{AppAction, Tabs};
use super::{Workspace, keeps_the_keyboard};
use crate::findable::Findable as _;
use crate::session_view::{SessionView, TabStatus};
use crate::window_state;

pub const HEIGHT: Pixels = px(20.);
const SECOND: Duration = Duration::from_secs(1);

/// Moves the connection time on. Nothing is drawn for it while nobody can see it.
pub fn tick(window: &mut Window, cx: &mut Context<Workspace>) {
    cx.spawn_in(window, async move |this, cx| {
        loop {
            cx.background_executor().timer(SECOND).await;
            let ticked = this.update_in(cx, |this, window, cx| {
                let counts = (this.current.as_ref()).is_some_and(|tab| tab.read(cx).is_open());
                if counts && !this.only_terminals && window.is_window_active() {
                    cx.notify();
                }
            });
            if ticked.is_err() {
                return;
            }
        }
    })
    .detach();
}

/// Hours, minutes and seconds.
fn clock(time: Duration) -> String {
    let seconds = time.as_secs();
    let (hours, minutes) = (seconds / 3600, seconds / 60 % 60);
    format!("{hours:02}:{minutes:02}:{:02}", seconds % 60)
}

fn state(view: &SessionView) -> String {
    match view.tab_status() {
        TabStatus::Connecting => "Connecting".into(),
        TabStatus::NeedsAnswer => "Waiting for an answer".into(),
        TabStatus::Closed => "Disconnected".into(),
        TabStatus::Connected | TabStatus::NewOutput => match view.open_for() {
            Some(time) => format!("Connected {}", clock(time)),
            None => "Connected".into(),
        },
    }
}

/// What the terminal in use is connected to, from left to right.
fn details(view: &SessionView) -> Vec<String> {
    let connection = view.connection();
    let protocol = connection.protocol();
    let place = match connection.address() {
        Some(port) if connection.is_serial() => format!("{protocol} on {port}"),
        Some(address) => format!("{protocol} to {address}"),
        None => protocol.to_owned(),
    };
    let logging = match view.log_path() {
        Some(_) => "Logging on",
        None => "Logging off",
    };
    if !view.has_terminal() {
        return vec![place];
    }
    let size = view.grid_now();
    let mut details = vec![place, logging.into()];
    details.extend(connection.terminal_name().map(Into::into));
    details.push(format!("{} x {}", size.columns, size.rows));
    // The only encoding there is so far.
    details.push("UTF-8".into());
    details
}

impl Workspace {
    pub(super) fn status_bar(&self, cx: &mut Context<Self>) -> Div {
        let view = self.current.as_ref().map(|tab| tab.read(cx));
        let state = view.map(state);
        let details = view.map(details).unwrap_or_default();
        let side = || {
            div()
                .flex()
                .min_w_0()
                .gap_4()
                .whitespace_nowrap()
                .overflow_hidden()
        };
        let locked = window_state::get(cx).locked;
        let (icon, tip) = match locked {
            true => (IconName::Lock, "The layout is locked. Click to unlock it"),
            false => (
                IconName::LockOpen,
                "Lock the layout, so that nothing moves by accident",
            ),
        };
        let lock = Button::new("lock-layout")
            .icon(Icon::new(icon).size(px(11.)))
            .ghost()
            .size(px(18.))
            .tab_stop(false)
            .tooltip(tip)
            .accessibility_label(AppAction::LockLayout.name())
            .on_click(cx.listener(|this, _, window, cx| {
                this.run(AppAction::LockLayout, None, window, cx);
            }));
        let left = side()
            .items_center()
            .child(lock)
            .children(state)
            .children(self.dropped(cx))
            .child(self.saver.clone());
        let right = side().children(details.into_iter().map(|detail| div().child(detail)));
        let theme = cx.theme();
        keeps_the_keyboard(div())
            .flex()
            .flex_none()
            .items_center()
            .justify_between()
            .gap_4()
            .h(HEIGHT)
            .px_2()
            .bg(theme.background)
            .border_t_1()
            .border_color(theme.border)
            .text_size(px(11.))
            .text_color(theme.muted_foreground)
            .child(left)
            .child(right)
    }

    /// Reconnects every tab that dropped with one click. A single one has its own button.
    fn dropped(&self, cx: &mut Context<Self>) -> Option<gpui::AnyElement> {
        let all = AppAction::Reconnect(Tabs::All);
        let number = self.affected(all, None, cx).len();
        if number < 2 {
            return None;
        }
        let accent = cx.theme().ring;
        let link = div()
            .id("reconnect-all")
            .relative()
            .findable(|| "reconnect-all".into())
            .text_color(accent)
            .cursor_pointer()
            .hover(|style| style.underline())
            .child(format!("Reconnect {number} disconnected tabs"))
            .on_click(cx.listener(move |this, _, window, cx| this.run(all, None, window, cx)));
        Some(link.into_any_element())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_time_is_read_like_a_clock() {
        for (seconds, expected) in [(5, "00:00:05"), (4360, "01:12:40"), (360_000, "100:00:00")] {
            assert_eq!(clock(Duration::from_secs(seconds)), expected);
        }
    }
}
