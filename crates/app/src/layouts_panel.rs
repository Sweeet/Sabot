//! The layouts that were saved by name: opening, saving and deleting them.

use gpui::{
    AnyElement, AppContext as _, Context, Entity, EventEmitter, FontWeight,
    InteractiveElement as _, IntoElement, KeyDownEvent, MouseDownEvent, ParentElement as _, Render,
    SharedString, StatefulInteractiveElement as _, Styled as _, Subscription, WeakEntity, Window,
    div, prelude::FluentBuilder as _, px,
};
use gpui_kit::component::{
    ActiveTheme as _, Disableable as _,
    button::ButtonVariants as _,
    input::{InputEvent, InputState},
};
use settings::{LayoutsFile, SavedLayout};

use crate::findable::Findable as _;
use crate::panel::small_button;
use crate::quick_connect::{hint, small_input};
use crate::theme::TEXT_SIZE;
use crate::workspace::{TITLE_BAR_HEIGHT, Workspace};

pub enum LayoutsEvent {
    Open(Box<SavedLayout>),
    Dismiss,
}

pub struct LayoutsPanel {
    workspace: WeakEntity<Workspace>,
    /// `None` if the system doesn't say where settings go.
    file: Option<LayoutsFile>,
    /// `None` until they are read.
    layouts: Option<Vec<SavedLayout>>,
    name: Entity<InputState>,
    /// The name of the one that waits for the user to confirm.
    deleting: Option<String>,
    error: Option<SharedString>,
    _typed: Subscription,
}

impl EventEmitter<LayoutsEvent> for LayoutsPanel {}

impl LayoutsPanel {
    pub fn new(
        workspace: WeakEntity<Workspace>,
        file: Option<LayoutsFile>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let name = cx.new(|cx| InputState::new(window, cx).placeholder("Name"));
        let typed = cx.subscribe(&name, |this, _, event, cx| match event {
            InputEvent::PressEnter { .. } => this.save(cx),
            InputEvent::Change => {
                this.error = None;
                cx.notify();
            }
            _ => {}
        });
        name.update(cx, |name, cx| name.focus(window, cx));
        let mut this = Self {
            workspace,
            file,
            layouts: None,
            name,
            deleting: None,
            error: None,
            _typed: typed,
        };
        this.change(LayoutsFile::read, cx);
        this
    }

    /// Does something with the file, and shows what is in it then.
    fn change(
        &mut self,
        change: impl FnOnce(&LayoutsFile) -> Result<Vec<SavedLayout>, String> + Send + 'static,
        cx: &mut Context<Self>,
    ) {
        let file = self.file.clone();
        let changed = cx.background_spawn(async move {
            let file = file.ok_or("Could not find the settings folder.")?;
            change(&file)
        });
        cx.spawn(async move |this, cx| {
            let changed = changed.await;
            // This fails when the panel has closed.
            let _ = this.update(cx, |this, cx| {
                match changed {
                    Ok(layouts) => {
                        this.layouts = Some(layouts);
                        this.error = None;
                    }
                    Err(error) => this.error = Some(error.into()),
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn typed_name(&self, cx: &Context<Self>) -> String {
        self.name.read(cx).value().trim().to_owned()
    }

    fn save(&mut self, cx: &mut Context<Self>) {
        let name = self.typed_name(cx);
        if name.is_empty() {
            self.error = Some("Type a name for the layout.".into());
            cx.notify();
            return;
        }
        let Some(workspace) = self.workspace.upgrade() else {
            return;
        };
        let layout = workspace.read(cx).as_layout(name, cx);
        self.change(move |file| file.save(layout), cx);
    }

    fn key_down(&mut self, event: &KeyDownEvent, _: &mut Window, cx: &mut Context<Self>) {
        if event.keystroke.key == "escape" {
            cx.stop_propagation();
            match self.deleting.take() {
                Some(_) => cx.notify(),
                None => cx.emit(LayoutsEvent::Dismiss),
            }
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
            cx.emit(LayoutsEvent::Dismiss);
        }
    }

    fn row(&self, place: usize, layout: &SavedLayout, cx: &mut Context<Self>) -> AnyElement {
        let name = layout.name.clone();
        let asks = self.deleting.as_ref() == Some(&name);
        let quiet = cx.theme().muted_foreground;
        let tabs = match layout.tabs.all_tabs().len() {
            1 => "1 tab".to_owned(),
            tabs => format!("{tabs} tabs"),
        };
        let (open, delete) = (layout.clone(), name.clone());
        let buttons = div().flex().flex_none().gap_1();
        let buttons = match asks {
            true => buttons
                .child(
                    small_button("delete", "Delete")
                        .danger()
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.deleting = None;
                            let name = delete.clone();
                            this.change(move |file| file.delete(&name), cx);
                        })),
                )
                .child(
                    small_button("keep", "Cancel").on_click(cx.listener(|this, _, _, cx| {
                        this.deleting = None;
                        cx.notify();
                    })),
                ),
            false => buttons
                .child(
                    small_button("open", "Open").on_click(cx.listener(move |_, _, _, cx| {
                        cx.emit(LayoutsEvent::Open(Box::new(open.clone())));
                    })),
                )
                .child(small_button("ask", "Delete").on_click(cx.listener(
                    move |this, _, _, cx| {
                        this.deleting = Some(delete.clone());
                        cx.notify();
                    },
                ))),
        };
        let found = format!("layout {name}");
        div()
            .id(("layout", place))
            .relative()
            .findable(|| found)
            .flex()
            .items_center()
            .gap_2()
            .child(div().min_w_0().truncate().child(name))
            .child(
                div()
                    .flex_grow_1()
                    .flex_shrink_0()
                    .text_color(quiet)
                    .child(tabs),
            )
            .child(buttons)
            .into_any_element()
    }
}

impl Render for LayoutsPanel {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let layouts = self.layouts.clone().unwrap_or_default();
        let rows: Vec<_> = (layouts.iter().enumerate())
            .map(|(place, layout)| self.row(place, layout, cx))
            .collect();
        let empty = (self.layouts.is_some() && rows.is_empty()).then(|| {
            hint(
                "A layout is the tabs, splits and panels of this window, saved under a name.",
                cx,
            )
        });
        let typed = self.typed_name(cx);
        let label = match layouts.iter().any(|layout| layout.name == typed) {
            true => "Replace with this window",
            false => "Save this window",
        };
        let save = small_button("save-layout", label)
            .disabled(typed.is_empty())
            .on_click(cx.listener(|this, _, _, cx| this.save(cx)));
        let theme = cx.theme();
        let error = (self.error.clone()).map(|error| div().text_color(theme.danger).child(error));
        div()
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
            .child(div().font_weight(FontWeight::SEMIBOLD).child("Layouts"))
            .children(empty)
            .when(!rows.is_empty(), |panel| {
                let list = div().id("layouts").max_h(px(300.)).overflow_y_scroll();
                panel.child(list.flex().flex_col().gap_1().children(rows))
            })
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .pt_2()
                    .border_t_1()
                    .border_color(theme.window_border)
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .child(small_input(&self.name, "Name")),
                    )
                    .child(save),
            )
            .children(error)
    }
}
