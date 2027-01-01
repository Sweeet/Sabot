//! The templates in the sidebar.

use gpui::{
    AnyElement, ClickEvent, Context, EventEmitter, FocusHandle, InteractiveElement as _,
    IntoElement, KeyDownEvent, MouseButton, ParentElement as _, Pixels, Render, SharedString,
    StatefulInteractiveElement as _, Styled as _, WeakEntity, Window, div,
    prelude::FluentBuilder as _, px,
};
use gpui_kit::component::{
    ActiveTheme as _,
    button::ButtonVariants as _,
    menu::{ContextMenuExt as _, PopupMenuItem},
};
use settings::{Template, new_id};

use crate::form_values::Editing;
use crate::mark;
use crate::panel::small_button;
use crate::saved::{self, Saved};
use crate::tree::{label, sort_key};

const ROW_HEIGHT: Pixels = px(20.);

pub enum TemplateListEvent {
    /// Show Quick Connect with it.
    Use(Box<Template>),
    Edit(Editing),
    /// Give the keyboard back to the terminal.
    Leave,
}

impl EventEmitter<TemplateListEvent> for TemplateList {}

pub struct TemplateList {
    focus: FocusHandle,
    /// The ID of the row that the keys work on.
    selected: Option<String>,
    /// Waits for the user to confirm.
    deleting: Option<Template>,
}

impl TemplateList {
    /// The section's heading.
    pub const NAME: &str = "Templates";

    pub fn new(cx: &mut Context<Self>) -> Self {
        cx.observe_global::<Saved>(|_, cx| cx.notify()).detach();
        Self {
            focus: cx.focus_handle(),
            selected: None,
            deleting: None,
        }
    }

    pub fn select(&mut self, id: &str, cx: &mut Context<Self>) {
        self.selected = Some(id.into());
        cx.notify();
    }

    pub fn add(&mut self, cx: &mut Context<Self>) {
        let template = Template {
            id: new_id(),
            ..Template::default()
        };
        self.edit(template, true, cx);
    }

    fn edit(&mut self, template: Template, is_new: bool, cx: &mut Context<Self>) {
        let template = Box::new(template);
        cx.emit(TemplateListEvent::Edit(Editing::Template {
            template,
            is_new,
        }));
    }

    /// By name.
    fn templates(&self, cx: &Context<Self>) -> Vec<Template> {
        let mut templates = cx.global::<Saved>().sessions().templates.clone();
        templates.sort_by_cached_key(|template| sort_key(&template.name));
        templates
    }

    /// The copy is only saved from the editor.
    fn clone_template(&mut self, template: &Template, cx: &mut Context<Self>) {
        let templates = self.templates(cx);
        let taken = |name: &str| templates.iter().any(|template| template.name == name);
        let name = (2..)
            .map(|number| format!("{} ({number})", template.name))
            .find(|name| !taken(name));
        let copy = Template {
            id: new_id(),
            name: name.unwrap_or_default(),
            default: false,
            ..template.clone()
        };
        self.edit(copy, true, cx);
    }

    fn ask_to_delete(&mut self, template: Template, window: &mut Window, cx: &mut Context<Self>) {
        self.deleting = Some(template);
        self.focus.focus(window, cx);
        cx.notify();
    }

    fn delete(&mut self, cx: &mut Context<Self>) {
        if let Some(Template { id, .. }) = self.deleting.take() {
            saved::change(move |all| all.remove_template(&id), cx);
            cx.notify();
        }
    }

    fn key_down(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let held = event.keystroke.modifiers;
        if held.control || held.alt || held.platform || held.shift {
            return;
        }
        let key = event.keystroke.key.as_str();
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
        let templates = self.templates(cx);
        let selected = self.selected.as_deref();
        let place = templates
            .iter()
            .position(|template| Some(&*template.id) == selected);
        let go_to = match key {
            "down" => Some(place.map_or(0, |place| place + 1)),
            "up" => Some(place.map_or(0, |place| place.saturating_sub(1))),
            _ => None,
        };
        match (key, place.and_then(|place| templates.get(place))) {
            ("escape", _) => cx.emit(TemplateListEvent::Leave),
            ("enter", Some(template)) => {
                cx.emit(TemplateListEvent::Use(Box::new(template.clone())));
            }
            ("delete", Some(template)) => self.ask_to_delete(template.clone(), window, cx),
            _ => match go_to.and_then(|place| templates.get(place)) {
                Some(template) => self.select(&template.id, cx),
                None if go_to.is_some() => {}
                None => return,
            },
        }
        cx.stop_propagation();
    }

    fn row(&self, index: usize, template: Template, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme();
        let (quiet, accent) = (theme.muted_foreground, theme.ring);
        let selected = self.selected.as_ref() == Some(&template.id);
        let small = |text: &'static str| {
            let small = div().flex_none().text_size(px(10.5)).text_color(quiet);
            small.child(text)
        };
        let protocol = template.settings.protocol.unwrap_or_default();
        let (left, right) = (template.id.clone(), template.id.clone());
        let clicked = template.clone();
        let list = cx.weak_entity();
        div()
            .id(("template", index))
            .flex()
            .flex_none()
            .items_center()
            .gap_2()
            .h(ROW_HEIGHT)
            .w_full()
            .pl(px(24.))
            .pr_3()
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
            .children(mark::shown(template.settings.mark).map(|mark| mark::sign(mark, px(11.))))
            .children(template.default.then(|| small("default")))
            .child(small(label(protocol)))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, _, _, cx| this.select(&left, cx)),
            )
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(move |this, _, _, cx| this.select(&right, cx)),
            )
            .on_click(cx.listener(move |_, event: &ClickEvent, _, cx| {
                if event.click_count() == 2 {
                    cx.emit(TemplateListEvent::Use(Box::new(clicked.clone())));
                }
            }))
            .context_menu(move |menu, _, _| {
                let item = |label: &'static str, act: Act| item(label, &template, &list, act);
                menu.item(item("Connect to an address…", |_, template, _, cx| {
                    cx.emit(TemplateListEvent::Use(Box::new(template)));
                }))
                .item(item("Edit", |list, template, _, cx| {
                    list.edit(template, false, cx);
                }))
                .item(item("Clone", |list, template, _, cx| {
                    list.clone_template(&template, cx);
                }))
                .item(
                    item("Use as default", |_, template, _, cx| {
                        let id = (!template.default).then_some(template.id);
                        saved::change(move |all| all.use_by_default(id.as_deref()), cx);
                    })
                    .checked(template.default),
                )
                .separator()
                .item(item("Delete", |list, template, window, cx| {
                    list.ask_to_delete(template, window, cx);
                }))
            })
            .into_any_element()
    }

    fn confirmation(&self, cx: &mut Context<Self>) -> Option<impl IntoElement + use<>> {
        let Template { name, .. } = self.deleting.as_ref()?;
        let delete = small_button("delete-template", "Delete")
            .danger()
            .on_click(cx.listener(|this, _, _, cx| this.delete(cx)));
        let cancel =
            small_button("keep-template", "Cancel").on_click(cx.listener(|this, _, _, cx| {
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
                .child(format!(
                    "Delete the template \"{name}\"? Sessions made with it stay as they are."
                ))
                .child(div().flex().gap_2().child(delete).child(cancel)),
        )
    }
}

type Act = fn(&mut TemplateList, Template, &mut Window, &mut Context<TemplateList>);

/// An item that does something after the menu has closed, which gives the keyboard back to where it
/// was.
fn item(
    label: impl Into<SharedString>,
    template: &Template,
    list: &WeakEntity<TemplateList>,
    act: Act,
) -> PopupMenuItem {
    let (template, list) = (template.clone(), list.clone());
    PopupMenuItem::new(label).on_click(move |_, window, cx| {
        let (template, list) = (template.clone(), list.clone());
        window.defer(cx, move |window, cx| {
            // This fails when the window is closing.
            let _ = list.update(cx, |list, cx| act(list, template, window, cx));
        });
    })
}

impl Render for TemplateList {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let templates = self.templates(cx).into_iter().enumerate();
        let rows: Vec<_> = templates
            .map(|(index, template)| self.row(index, template, cx))
            .collect();
        let quiet = cx.theme().muted_foreground;
        let empty = rows.is_empty().then(|| {
            let about = "None yet. Use + to make one, or right-click a session and choose Save as \
                         template.";
            div().px_2().py_1().text_color(quiet).child(about)
        });
        div()
            .size_full()
            .flex()
            .flex_col()
            .on_key_down(cx.listener(Self::key_down))
            .child(
                div()
                    .id("template-list")
                    .track_focus(&self.focus)
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .flex()
                    .flex_col()
                    .children(empty)
                    .children(rows),
            )
            .children(self.confirmation(cx))
    }
}
