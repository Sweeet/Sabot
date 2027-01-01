//! The logon steps in the session editor.

use gpui::{
    App, AppContext as _, Context, Entity, EventEmitter, IntoElement, ParentElement as _, Render,
    SharedString, Styled as _, Subscription, Window, div, px,
};
use gpui_kit::component::{
    ActiveTheme as _, Icon, IconName,
    button::{Button, ButtonVariants as _},
    input::{InputEvent, InputState},
};
use settings::SavedStep;

use crate::logins::Logins;
use crate::logon;
use crate::panel::small_button;
use crate::quick_connect::{credential_menu, escape, hint, small_input, unescape};

pub enum StepRowsEvent {
    Changed,
    /// Enter was pressed.
    Accept,
}

impl EventEmitter<StepRowsEvent> for StepRows {}

pub struct StepRows {
    rows: Vec<StepRow>,
    /// Each row keeps its ID while others come and go.
    next_id: usize,
}

struct StepRow {
    id: usize,
    wait_for: Entity<InputState>,
    send: Entity<InputState>,
    seconds: Entity<InputState>,
    credential: Option<String>,
    _typed: [Subscription; 3],
}

impl StepRows {
    pub fn new(steps: &[SavedStep], window: &mut Window, cx: &mut Context<Self>) -> Self {
        let (rows, next_id) = (vec![], 0);
        let mut this = Self { rows, next_id };
        this.show(steps, window, cx);
        this
    }

    /// Shows other steps, such as the folder's.
    pub fn show(&mut self, steps: &[SavedStep], window: &mut Window, cx: &mut Context<Self>) {
        self.rows = (steps.iter())
            .map(|step| self.new_row(step, window, cx))
            .collect();
        cx.notify();
    }

    fn new_row(
        &mut self,
        step: &SavedStep,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> StepRow {
        self.next_id += 1;
        let mut field = |text: String, empty: &str| {
            let empty = empty.to_owned();
            cx.new(|cx| {
                InputState::new(window, cx)
                    .default_value(text)
                    .placeholder(empty)
            })
        };
        let seconds = step.seconds.map(|seconds| seconds.to_string());
        let wait_for = field(step.wait_for.clone(), "Until it is quiet");
        let send = field(escape(&step.send), "Nothing");
        let seconds = field(seconds.unwrap_or_default(), &SavedStep::SECONDS.to_string());
        let typed = [&wait_for, &send, &seconds].map(|input| {
            cx.subscribe(input, |_, _, event, cx| match event {
                InputEvent::PressEnter { .. } => cx.emit(StepRowsEvent::Accept),
                InputEvent::Change => cx.emit(StepRowsEvent::Changed),
                _ => {}
            })
        });
        StepRow {
            id: self.next_id,
            wait_for,
            send,
            seconds,
            credential: step.credential.clone(),
            _typed: typed,
        }
    }

    /// What was typed. The error is a sentence for the user. Steps that do nothing are left out.
    pub fn steps(&self, cx: &App) -> Result<Vec<SavedStep>, String> {
        let mut steps = vec![];
        for (index, row) in self.rows.iter().enumerate() {
            let text = |input: &Entity<InputState>| input.read(cx).value();
            let number = index + 1;
            let send = unescape(&text(&row.send))
                .map_err(|why| format!("In what step {number} sends, {why}"))?;
            let seconds = match text(&row.seconds).trim() {
                "" => None,
                seconds => Some(
                    (seconds.parse().ok())
                        .filter(|seconds| (1..=SavedStep::MOST_SECONDS).contains(seconds))
                        .ok_or_else(|| {
                            let most = SavedStep::MOST_SECONDS;
                            format!("Step {number} can wait for 1 to {most} seconds.")
                        })?,
                ),
            };
            let step = SavedStep {
                wait_for: text(&row.wait_for).to_string(),
                credential: row.credential.clone().filter(|_| uses_credential(&send)),
                send,
                seconds,
            };
            if !(step.wait_for.is_empty() && step.send.is_empty()) {
                steps.push(step);
            }
        }
        Ok(steps)
    }

    /// Adds steps after the ones that are there.
    pub fn add(&mut self, more: Vec<SavedStep>, window: &mut Window, cx: &mut Context<Self>) {
        // With a mistake in the others, they have to stay as they are typed.
        match self.steps(cx) {
            Ok(steps) if !more.iter().all(|step| *step == SavedStep::default()) => {
                self.show(&logon::join(steps, more), window, cx);
            }
            _ => {
                for step in &more {
                    let row = self.new_row(step, window, cx);
                    row.wait_for.update(cx, |input, cx| input.focus(window, cx));
                    self.rows.push(row);
                }
            }
        }
        cx.emit(StepRowsEvent::Changed);
        cx.notify();
    }

    fn remove(&mut self, id: usize, cx: &mut Context<Self>) {
        self.rows.retain(|row| row.id != id);
        cx.emit(StepRowsEvent::Changed);
        cx.notify();
    }

    fn row(&self, index: usize, row: &StepRow, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let id = row.id;
        let sends = row.send.read(cx).value();
        let remove = Button::new(("remove-step", id))
            .icon(Icon::new(IconName::Close).size(px(12.)))
            .ghost()
            .size(px(20.))
            .tab_stop(false)
            .tooltip("Remove this step")
            .accessibility_label(format!("Remove step {}", index + 1))
            .on_click(cx.listener(move |this, _, _, cx| this.remove(id, cx)));
        let quiet = cx.theme().muted_foreground;
        let number = || div().w(px(14.)).flex_none().text_color(quiet);
        let credential = uses_credential(&sends).then(|| {
            let credentials = cx.global::<Logins>().credentials();
            let label = match &row.credential {
                None => SESSIONS.into(),
                Some(id) if id.is_empty() => ASK.into(),
                Some(id) => (credentials.get(id))
                    .map_or("Deleted credential".into(), |known| known.name.clone()),
            };
            let this = cx.weak_entity();
            let choose = move |chosen: Option<String>, _: &mut Window, cx: &mut App| {
                // This fails when the form has closed.
                let _ = this.update(cx, |this, cx| {
                    if let Some(row) = this.rows.iter_mut().find(|row| row.id == id) {
                        row.credential = chosen;
                    }
                    cx.emit(StepRowsEvent::Changed);
                    cx.notify();
                });
            };
            credential_menu(
                ("step-credential", id),
                label,
                vec![(SESSIONS, None), (ASK, Some(String::new()))],
                choose,
            )
        });
        div()
            .flex()
            .flex_col()
            .gap_1()
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(number().child(SharedString::from((index + 1).to_string())))
                    .child(div().flex_1().child(small_input(&row.wait_for, "Wait for")))
                    .child(div().flex_1().child(small_input(&row.send, "Send")))
                    .child(remove),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(number())
                    .child(hint("Gives up after", cx).flex_none())
                    .child(small_input(&row.seconds, "Seconds").w(px(44.)))
                    .child(hint("s", cx).flex_none())
                    .child(div().flex_1())
                    .children(credential)
                    .child(div().w(px(20.)).flex_none()),
            )
    }
}

/// What a step can use instead of a saved credential of its own.
const SESSIONS: &str = "The session's credential";
const ASK: &str = "Ask me";

fn uses_credential(send: &str) -> bool {
    [SavedStep::USER, SavedStep::PASSWORD]
        .iter()
        .any(|name| send.contains(name))
}

impl Render for StepRows {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let quiet = cx.theme().muted_foreground;
        let heading = (!self.rows.is_empty()).then(|| {
            let word = |text: &'static str| div().flex_1().text_color(quiet).child(text);
            div()
                .flex()
                .gap_2()
                .child(div().w(px(14.)).flex_none())
                .child(word("Wait for"))
                .child(word("Then send"))
                .child(div().w(px(20.)).flex_none())
        });
        let rows: Vec<_> = (self.rows.iter().enumerate())
            .map(|(index, row)| self.row(index, row, cx))
            .collect();
        type Steps = fn() -> Vec<SavedStep>;
        let add = |id, label, steps: Steps, cx: &mut Context<Self>| {
            small_button(id, label)
                .on_click(cx.listener(move |this, _, window, cx| this.add(steps(), window, cx)))
        };
        div()
            .flex()
            .flex_col()
            .gap_2()
            .children(heading)
            .children(rows)
            .child(
                div()
                    .flex()
                    .gap_2()
                    .child(add(
                        "add-step",
                        "Add step",
                        || vec![SavedStep::default()],
                        cx,
                    ))
                    .child(add("enable", "Enable login", logon::enable_login, cx))
                    .child(add("tl1", "TL1 login", logon::tl1_login, cx)),
            )
    }
}
