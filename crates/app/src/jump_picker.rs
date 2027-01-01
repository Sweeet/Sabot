//! Finds the saved session that a connection goes through.

use std::collections::HashSet;
use std::sync::Arc;

use gpui::{
    AppContext as _, Context, CursorStyle, Entity, EventEmitter, InteractiveElement as _,
    IntoElement, KeyDownEvent, ParentElement as _, Render, StatefulInteractiveElement as _,
    Styled as _, Subscription, Window, div, prelude::FluentBuilder as _, px,
};
use gpui_kit::component::{
    ActiveTheme as _,
    input::{InputEvent, InputState},
};
use settings::{Protocol, Sessions};

use crate::quick_connect::{hint, small_input};
use crate::tree::{Found, Tree};

const MOST: usize = 6;

pub enum JumpPickerEvent {
    /// The ID of a session, or `None` to go through none.
    Chosen(Option<String>),
    Dismiss,
}

impl EventEmitter<JumpPickerEvent> for JumpPicker {}

pub struct JumpPicker {
    input: Entity<InputState>,
    /// `None` until they are put together.
    known: Option<Known>,
    found: Vec<Found>,
    _typed: Subscription,
}

struct Known {
    /// Only the sessions that use SSH.
    tree: Tree,
    /// The IDs of the ones that others go through already. They are shown first.
    used: HashSet<String>,
}

impl Known {
    fn new(all: &Sessions, without: &HashSet<String>) -> Self {
        let mut ssh = all.clone();
        ssh.sessions.retain(|session| {
            all.protocol_of(session) == Protocol::Ssh && !without.contains(&session.id)
        });
        let folders = all.folders.iter().map(|folder| &folder.settings);
        let settings = folders.chain(all.sessions.iter().map(|session| &session.settings));
        Self {
            tree: Tree::new(&ssh),
            used: settings.filter_map(|s| s.jump_host.clone()).collect(),
        }
    }

    fn find(&self, text: &str) -> Vec<Found> {
        if !text.trim().is_empty() {
            return self.tree.find(text, MOST);
        }
        let (mut used, others): (Vec<_>, Vec<_>) = (self.tree.find("", usize::MAX).into_iter())
            .partition(|found| self.used.contains(&*found.id));
        used.extend(others);
        used.truncate(MOST);
        used
    }
}

impl JumpPicker {
    /// `without` has the IDs of the sessions that are being edited.
    pub fn new(
        all: Arc<Sessions>,
        without: HashSet<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let input =
            cx.new(|cx| InputState::new(window, cx).placeholder("Find a saved SSH session"));
        input.update(cx, |input, cx| input.focus(window, cx));
        let typed = cx.subscribe(&input, |this, _, event, cx| match event {
            InputEvent::Change => this.find(cx),
            InputEvent::PressEnter { .. } => {
                if let Some(first) = this.found.first() {
                    cx.emit(JumpPickerEvent::Chosen(Some(first.id.to_string())));
                }
            }
            _ => {}
        });
        let known = cx.background_spawn(async move { Known::new(&all, &without) });
        cx.spawn(async move |this, cx| {
            let known = known.await;
            // This fails when it has closed.
            let _ = this.update(cx, |this, cx| {
                this.known = Some(known);
                this.find(cx);
            });
        })
        .detach();
        Self {
            input,
            known: None,
            found: vec![],
            _typed: typed,
        }
    }

    fn find(&mut self, cx: &mut Context<Self>) {
        let text = self.input.read(cx).value();
        self.found = (self.known.as_ref()).map_or(vec![], |known| known.find(&text));
        cx.notify();
    }

    fn key_down(&mut self, event: &KeyDownEvent, _: &mut Window, cx: &mut Context<Self>) {
        match event.keystroke.key.as_str() {
            "escape" => cx.emit(JumpPickerEvent::Dismiss),
            // It would save the form.
            "enter" => {}
            _ => return,
        }
        cx.stop_propagation();
    }
}

impl Render for JumpPicker {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let quiet = cx.theme().muted_foreground;
        let none = (None, "None".into(), "Connect directly".into());
        let found = self.found.iter().map(|found| {
            let place = match found.place.is_empty() {
                true => found.address.clone(),
                false => format!("{}  {}", found.address, found.place).into(),
            };
            (Some(found.id.to_string()), found.name.clone(), place)
        });
        let rows = std::iter::once(none).chain(found).enumerate();
        let rows = rows.map(|(index, (id, name, place))| {
            div()
                .id(("jump-host", index))
                .flex()
                .items_center()
                .gap_2()
                .h(px(22.))
                .px_2()
                .cursor(CursorStyle::PointingHand)
                .hover(|style| style.bg(gpui::white().opacity(0.05)))
                .child(div().flex_none().max_w(px(180.)).truncate().child(name))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .truncate()
                        .text_color(quiet)
                        .child(place),
                )
                .on_click(cx.listener(move |_, _, _, cx| {
                    cx.emit(JumpPickerEvent::Chosen(id.clone()));
                }))
        });
        let rows: Vec<_> = rows.collect();
        let nothing = self.known.is_some() && self.found.is_empty();
        div()
            .flex_1()
            .min_w_0()
            .flex()
            .flex_col()
            .gap_1()
            .on_key_down(cx.listener(Self::key_down))
            .child(small_input(&self.input, "Jump host"))
            .child(
                div()
                    .py_1()
                    .border_1()
                    .border_color(cx.theme().window_border)
                    .rounded(px(4.))
                    .children(rows)
                    .when(nothing, |list| {
                        list.child(hint("No saved SSH session fits.", cx).px_2())
                    }),
            )
    }
}
