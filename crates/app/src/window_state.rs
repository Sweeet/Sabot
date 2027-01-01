//! How the window was left, for the next start.

use std::time::Duration;

use gpui::{App, AsyncApp, BorrowAppContext as _, Global};
use settings::{State, StateFile};

/// Before it is written.
const DELAY: Duration = Duration::from_millis(300);

#[derive(Default)]
pub struct WindowState {
    /// `None` in tests, and when the system doesn't say where settings go.
    file: Option<StateFile>,
    state: State,
    saving: bool,
}

impl Global for WindowState {}

pub async fn load(cx: &mut AsyncApp) {
    let file = StateFile::find();
    let reading = file.clone();
    let read = async move { reading.map_or_else(State::default, |file| file.read()) };
    let state = cx.background_executor().spawn(read).await;
    cx.update(|cx| {
        cx.set_global(WindowState {
            file,
            state,
            saving: false,
        });
    });
}

pub fn get(cx: &App) -> &State {
    &cx.global::<WindowState>().state
}

/// Changes it at once, and in the file soon after.
pub fn change(change: impl FnOnce(&mut State), cx: &mut App) {
    let start = cx.update_global(|window: &mut WindowState, _| {
        let old = window.state.clone();
        change(&mut window.state);
        let save = window.state != old && window.file.is_some();
        save && !std::mem::replace(&mut window.saving, true)
    });
    if !start {
        return;
    }
    cx.spawn(async move |cx| {
        loop {
            // Dragging an edge changes it many times a second.
            cx.background_executor().timer(DELAY).await;
            let (file, state) = cx.update(|cx| {
                let window = cx.global::<WindowState>();
                (window.file.clone(), window.state.clone())
            });
            let written = state.clone();
            let writing = async move { file.map(|file| file.write(&written)) };
            // If it fails, the next start looks a little different. That isn't worth a message.
            let _ = cx.background_executor().spawn(writing).await;
            let done = cx.update(|cx| {
                cx.update_global(|window: &mut WindowState, _| {
                    window.saving = window.state != state;
                    !window.saving
                })
            });
            if done {
                return;
            }
        }
    })
    .detach();
}
