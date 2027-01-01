//! The field of Quick Connect that says which template is used. While it has the keyboard, it shows
//! the templates, and typing finds one.

use gpui::{
    AnyElement, App, AppContext as _, Context, CursorStyle, Entity, EventEmitter, Focusable as _,
    InteractiveElement as _, IntoElement, KeyDownEvent, MouseButton, ParentElement as _, Render,
    ScrollHandle, SharedString, StatefulInteractiveElement as _, Styled as _, Window, div,
    prelude::FluentBuilder as _, px,
};
use gpui_kit::component::{
    ActiveTheme as _,
    input::{InputEvent, InputState, MoveDown, MoveUp},
};
use settings::{Sessions, Template};

use crate::quick_connect::{hint, small_input};
use crate::saved::Saved;
use crate::tree::{label, sort_key};

pub enum TemplatePickerEvent {
    Chosen(Box<Template>),
    /// It is done, and the address comes next.
    Leave,
}

impl EventEmitter<TemplatePickerEvent> for TemplatePicker {}

pub struct TemplatePicker {
    input: Entity<InputState>,
    chosen: Template,
    /// The settings of a saved session, which aren't a template.
    like: Option<Template>,
    /// Something was typed since the field was entered.
    typed: bool,
    choices: Vec<Template>,
    selected: usize,
    scroll: ScrollHandle,
}

impl TemplatePicker {
    pub fn new(chosen: Template, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let name = chosen.name.clone();
        let input = cx.new(|cx| InputState::new(window, cx).default_value(name));
        cx.subscribe_in(&input, window, |this, input, event, window, cx| {
            match event {
                InputEvent::Focus => {
                    input.update(cx, |input, cx| input.select_all(window, cx));
                    this.find(cx);
                }
                InputEvent::Change => {
                    // Enter counts as a change too.
                    if this.typed || input.read(cx).value() != *this.chosen.name {
                        this.typed = true;
                        this.find(cx);
                    }
                }
                InputEvent::PressEnter { .. } => this.accept(this.selected, window, cx),
                InputEvent::Blur => this.left(window, cx),
            }
            cx.notify();
        })
        .detach();
        let all = cx.global::<Saved>().sessions();
        let is_known = chosen.id.is_empty() || all.template(&chosen.id).is_some();
        Self {
            input,
            like: (!is_known).then(|| chosen.clone()),
            chosen,
            typed: false,
            choices: vec![],
            selected: 0,
            scroll: ScrollHandle::new(),
        }
    }

    #[cfg(test)]
    pub fn focus(&self, window: &mut Window, cx: &mut Context<Self>) {
        self.input.update(cx, |input, cx| input.focus(window, cx));
    }

    fn has_keyboard(&self, window: &Window, cx: &App) -> bool {
        self.input.read(cx).focus_handle(cx).is_focused(window)
    }

    fn find(&mut self, cx: &mut Context<Self>) {
        let text = match self.typed {
            true => self.input.read(cx).value(),
            false => SharedString::default(),
        };
        let all = cx.global::<Saved>().sessions();
        self.choices = choices(all, self.like.as_ref(), &text);
        let chosen = |template: &Template| template.id == self.chosen.id;
        let place = self.choices.iter().position(chosen);
        self.selected = place.filter(|_| !self.typed).unwrap_or(0);
        self.scroll.scroll_to_item(self.selected);
    }

    fn choose(&mut self, index: usize, cx: &mut Context<Self>) {
        if let Some(template) = self.choices.get(index).cloned() {
            self.chosen = template.clone();
            cx.emit(TemplatePickerEvent::Chosen(Box::new(template)));
        }
    }

    fn show_chosen(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.typed = false;
        let name = self.chosen.name.clone();
        (self.input).update(cx, |input, cx| input.set_value(name, window, cx));
    }

    fn accept(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        // Nothing fits what was typed.
        if index >= self.choices.len() {
            return;
        }
        self.choose(index, cx);
        self.show_chosen(window, cx);
        cx.emit(TemplatePickerEvent::Leave);
    }

    /// With Tab, for example. What was typed counts.
    fn left(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.typed && !self.input.read(cx).value().trim().is_empty() {
            self.choose(self.selected, cx);
        }
        self.show_chosen(window, cx);
    }

    fn move_by(&mut self, step: usize, cx: &mut Context<Self>) {
        if !self.choices.is_empty() {
            self.selected = (self.selected + step) % self.choices.len();
            self.scroll.scroll_to_item(self.selected);
            cx.notify();
        }
    }

    fn key_down(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        match event.keystroke.key.as_str() {
            "escape" => {
                self.show_chosen(window, cx);
                cx.emit(TemplatePickerEvent::Leave);
            }
            // It would connect.
            "enter" => {}
            _ => return,
        }
        cx.stop_propagation();
    }

    fn row(&self, index: usize, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme();
        let (quiet, accent) = (theme.muted_foreground, theme.ring);
        let template = &self.choices[index];
        let selected = index == self.selected;
        let what = match template.default {
            true => "default",
            false => "",
        };
        let small = |text: &'static str| {
            let small = div().flex_none().text_size(px(10.5)).text_color(quiet);
            small.child(text)
        };
        div()
            .id(("template", index))
            .flex()
            .flex_none()
            .items_center()
            .gap_2()
            .h(px(22.))
            .px_2()
            .cursor(CursorStyle::PointingHand)
            .when(selected, |row| row.bg(accent.opacity(0.2)))
            .when(!selected, |row| {
                row.hover(|style| style.bg(gpui::white().opacity(0.05)))
            })
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .child(template.name.clone()),
            )
            .child(small(what))
            .child(small(label(template.settings.protocol.unwrap_or_default())))
            .on_click(cx.listener(move |this, _, window, cx| this.accept(index, window, cx)))
            .into_any_element()
    }
}

/// The ones that have every word in their name, by name, after the one that is always there.
fn choices(all: &Sessions, like: Option<&Template>, text: &str) -> Vec<Template> {
    let text = text.to_lowercase();
    let words: Vec<&str> = text.split_whitespace().collect();
    let mut templates = all.templates.clone();
    templates.sort_by_cached_key(|template| sort_key(&template.name));
    let fits = |template: &Template| {
        let name = template.name.to_lowercase();
        words.iter().all(|word| name.contains(word))
    };
    let first = like.cloned().into_iter().chain([all.built_in_template()]);
    first.chain(templates).filter(fits).collect()
}

impl Render for TemplatePicker {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let list = self.has_keyboard(window, cx).then(|| {
            let rows: Vec<_> = (0..self.choices.len())
                .map(|index| self.row(index, cx))
                .collect();
            let nothing = rows.is_empty();
            let none_yet = cx.global::<Saved>().sessions().templates.is_empty();
            let about = match (nothing, none_yet) {
                (true, _) => Some("No template fits."),
                (_, true) => Some(
                    "Make your own under Templates in the sidebar, or right-click a session and \
                     choose Save as template.",
                ),
                _ => None,
            };
            div()
                .id("templates")
                .track_scroll(&self.scroll)
                .max_h(px(190.))
                .overflow_y_scroll()
                .flex()
                .flex_col()
                .py_1()
                .border_1()
                .border_color(cx.theme().window_border)
                .rounded(px(4.))
                // Otherwise the press would take the keyboard, and close the list before the click.
                .on_mouse_down(MouseButton::Left, |_, window, _| window.prevent_default())
                .children(rows)
                .children(about.map(|about| hint(about, cx).px_2()))
        });
        div()
            .flex_1()
            .min_w_0()
            .flex()
            .flex_col()
            .gap_1()
            .on_key_down(cx.listener(Self::key_down))
            .capture_action(cx.listener(|this, _: &MoveDown, _, cx| this.move_by(1, cx)))
            .capture_action(cx.listener(|this, _: &MoveUp, _, cx| {
                this.move_by(this.choices.len().saturating_sub(1), cx);
            }))
            .child(small_input(&self.input, "Template"))
            .children(list)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn typing_finds_a_template() {
        let template = |name: &str, default| Template {
            id: name.into(),
            name: name.into(),
            default,
            ..Template::default()
        };
        let all = Sessions {
            templates: vec![
                template("TL1 over SSH", true),
                template("router 10", false),
                template("Router 2", false),
            ],
            ..Sessions::default()
        };
        let names = |like: Option<&Template>, text: &str| -> Vec<String> {
            let choices = choices(&all, like, text).into_iter();
            choices.map(|template| template.name).collect()
        };
        assert_eq!(
            names(None, ""),
            ["Built-in", "Router 2", "router 10", "TL1 over SSH"]
        );
        assert_eq!(names(None, "ssh tl1"), ["TL1 over SSH"]);
        assert!(names(None, "switch").is_empty());
        let like = template("Like rtr", false);
        assert_eq!(names(Some(&like), "")[0], "Like rtr");
    }
}
