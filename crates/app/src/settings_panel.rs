//! The settings that people change often. The settings file has the rest.

use gpui::{
    App, AppContext as _, Context, Entity, EventEmitter, FocusHandle, FontWeight,
    InteractiveElement as _, IntoElement, KeyDownEvent, MouseDownEvent, ParentElement as _,
    PathPromptOptions, Render, SharedString, Styled as _, Subscription, Window, div, px,
};
use gpui_kit::component::{
    ActiveTheme as _,
    input::{InputEvent, InputState},
};
use settings::{Backspace, Bell, CursorStyle, Log, Settings, TabsAtStart, Terminal};

use crate::files_panel::{download_folder, open_download_folder};
use crate::panel::small_button;
use crate::preferences::{self, Preferences};
use crate::quick_connect::{choice_button, hint, row, small_input};
use crate::session_log;
use crate::theme::TEXT_SIZE;
use crate::workspace::{STRIP_WIDTH, TITLE_BAR_HEIGHT};

/// Common fonts with letters of equal width. The ones that are installed are offered.
const FONTS: [&str; 14] = [
    Terminal::DEFAULT_FONT,
    "Cascadia Mono",
    "Consolas",
    "Courier New",
    "DejaVu Sans Mono",
    "Fira Mono",
    "Hack",
    "IBM Plex Mono",
    "Liberation Mono",
    "Lucida Console",
    "Menlo",
    "Monaco",
    "SF Mono",
    "Source Code Pro",
];

pub struct Dismiss;

pub struct SettingsPanel {
    focus: FocusHandle,
    font: Entity<InputState>,
    /// Empty until they are listed.
    installed: Vec<String>,
    font_error: Option<SharedString>,
    log_name: Entity<InputState>,
    log_name_error: Option<SharedString>,
    _changes: [Subscription; 3],
}

impl EventEmitter<Dismiss> for SettingsPanel {}

impl SettingsPanel {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let name = cx.global::<Preferences>().terminal().font.clone();
        let font = cx.new(|cx| InputState::new(window, cx).default_value(name));
        let typed = cx.subscribe(&font, |this, _, event, cx| match event {
            InputEvent::PressEnter { .. } | InputEvent::Blur => this.use_typed_font(cx),
            InputEvent::Change => {
                this.font_error = None;
                cx.notify();
            }
            _ => {}
        });
        let name = cx.global::<Preferences>().log().file_name.clone();
        let log_name = cx.new(|cx| InputState::new(window, cx).default_value(name));
        let named = cx.subscribe(&log_name, |this, _, event, cx| match event {
            InputEvent::PressEnter { .. } | InputEvent::Blur => this.use_typed_log_name(cx),
            InputEvent::Change => {
                this.log_name_error = None;
                cx.notify();
            }
            _ => {}
        });
        let changed = cx.observe_global::<Preferences>(|_, cx| cx.notify());
        cx.spawn(async move |this, cx| {
            let installed = preferences::installed_fonts(cx).await;
            // This fails when the panel has closed.
            let _ = this.update(cx, |this, cx| {
                this.installed = installed;
                cx.notify();
            });
        })
        .detach();
        let focus = cx.focus_handle();
        focus.focus(window, cx);
        Self {
            focus,
            font,
            installed: vec![],
            font_error: None,
            log_name,
            log_name_error: None,
            _changes: [typed, named, changed],
        }
    }

    fn use_typed_font(&mut self, cx: &mut Context<Self>) {
        let typed = self.font.read(cx).value().trim().to_owned();
        if typed == cx.global::<Preferences>().terminal().font {
            return;
        }
        let same = |font: &&String| font.to_lowercase() == typed.to_lowercase();
        match self.installed.iter().find(same) {
            Some(font) => preferences::change_font(font.clone(), cx),
            None => {
                self.font_error = Some(format!("\"{typed}\" is not installed.").into());
                cx.notify();
            }
        }
    }

    fn use_typed_log_name(&mut self, cx: &mut Context<Self>) {
        let typed = self.log_name.read(cx).value().trim().to_owned();
        if typed == cx.global::<Preferences>().log().file_name {
            return;
        }
        match Log::check_file_name(&typed) {
            Ok(()) => {
                preferences::change(move |settings| settings.log.file_name = typed.clone(), cx);
            }
            Err(error) => {
                self.log_name_error = Some(format!("The name {error}.").into());
                cx.notify();
            }
        }
    }

    fn key_down(&mut self, event: &KeyDownEvent, _: &mut Window, cx: &mut Context<Self>) {
        if event.keystroke.key == "escape" {
            cx.emit(Dismiss);
            cx.stop_propagation();
        }
    }

    fn mouse_down_outside(
        &mut self,
        event: &MouseDownEvent,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // The title bar moves the window, and the button in the strip closes this by itself.
        if event.position.y > TITLE_BAR_HEIGHT && event.position.x > STRIP_WIDTH {
            cx.emit(Dismiss);
        }
    }

    fn fonts(&self, chosen: &str, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let offered = FONTS.into_iter().filter(|font| {
            *font == Terminal::DEFAULT_FONT || self.installed.iter().any(|name| name == font)
        });
        let buttons: Vec<_> = offered
            .map(|font| {
                let click = cx.listener(move |this, _, window, cx| {
                    this.font_error = None;
                    (this.font).update(cx, |input, cx| input.set_value(font, window, cx));
                    preferences::change_font(font.into(), cx);
                });
                choice_button(font, font, font == chosen, cx).on_click(click)
            })
            .collect();
        div().min_w_0().flex().flex_wrap().gap_1().children(buttons)
    }

    fn size(&self, size: f32, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let step = |id, label, name: &'static str, step: f32| {
            small_button(id, label)
                .accessibility_label(name)
                .on_click(move |_, _, cx| {
                    let change = move |settings: &mut Settings| {
                        let size = &mut settings.terminal.font_size;
                        *size =
                            (*size + step).clamp(Terminal::SMALLEST_FONT, Terminal::LARGEST_FONT);
                    };
                    preferences::change(change, cx);
                })
        };
        div()
            .flex()
            .items_center()
            .gap_2()
            .child(step("smaller", "−", "Smaller text", -1.))
            .child(div().w(px(26.)).text_center().child(size.to_string()))
            .child(step("larger", "+", "Larger text", 1.))
            .child(hint(
                if cfg!(target_os = "macos") {
                    "⌘+ and ⌘− zoom one tab"
                } else {
                    "Ctrl+Plus and Ctrl+Minus zoom one tab"
                },
                cx,
            ))
    }

    /// Buttons to choose one of a few.
    fn choices<T: Copy + PartialEq + Send + 'static>(
        &self,
        choices: &[(&'static str, T)],
        chosen: T,
        set: fn(&mut Settings, T),
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<T> {
        let buttons: Vec<_> = (choices.iter())
            .map(|&(label, choice)| {
                choice_button(label, label, choice == chosen, cx).on_click(move |_, _, cx| {
                    preferences::change(move |settings| set(settings, choice), cx);
                })
            })
            .collect();
        div().flex().gap_1().children(buttons)
    }

    fn highlights(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let lists = cx.global::<Preferences>().highlight_lists();
        let lists: Vec<_> = (lists.names().into_iter())
            .map(|name| (name.clone(), lists.is_on(name)))
            .collect();
        let buttons: Vec<_> = (lists.into_iter())
            .map(|(name, on)| {
                let label = SharedString::from(&name);
                choice_button(label.clone(), label, on, cx).on_click(move |_, _, cx| {
                    preferences::toggle_highlights(name.clone(), cx);
                })
            })
            .collect();
        div().min_w_0().flex().flex_wrap().gap_1().children(buttons)
    }

    fn logs(&self, every_connection: bool, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let choices = [("When I start one", false), ("Every connection", true)];
        let set = |settings: &mut Settings, every| settings.log.every_connection = every;
        let choices = self.choices(&choices, every_connection, set, cx);
        let open = small_button("open-log-folder", "Open folder")
            .on_click(|_, _, cx| session_log::open_folder(cx));
        div()
            .flex_1()
            .flex()
            .items_center()
            .justify_between()
            .child(choices)
            .child(open)
    }

    fn downloads(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let folder = download_folder(cx).map(|folder| folder.display().to_string());
        let change = small_button("change-download-folder", "Change")
            .on_click(|_, _, cx| choose_download_folder(cx));
        let open = small_button("open-download-folder", "Open folder")
            .on_click(|_, _, cx| open_download_folder(cx));
        div()
            .flex_1()
            .min_w_0()
            .flex()
            .items_center()
            .gap_2()
            .child(div().flex_1().min_w_0().truncate().children(folder))
            .child(change)
            .child(open)
    }
}

fn choose_download_folder(cx: &mut App) {
    let chosen = cx.prompt_for_paths(PathPromptOptions {
        files: false,
        directories: true,
        multiple: false,
        prompt: Some("Choose".into()),
    });
    cx.spawn(async move |cx| {
        // The outer error means that the app is closing.
        let Ok(chosen) = chosen.await else {
            return;
        };
        cx.update(|cx| match chosen {
            Ok(paths) => {
                if let Some(folder) = paths.and_then(|mut paths| paths.pop()) {
                    let folder = folder.to_string_lossy().into_owned();
                    let set = move |settings: &mut Settings| {
                        settings.files.download_folder = folder.clone();
                    };
                    preferences::change(set, cx);
                }
            }
            // Some Linux desktops have none.
            Err(_) => preferences::show_problem(
                "No folder picker opened. Set download_folder in the settings file.".into(),
                cx,
            ),
        });
    })
    .detach();
}

impl Render for SettingsPanel {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let terminal = cx.global::<Preferences>().terminal().clone();
        let fonts = self.fonts(&terminal.font, cx);
        let size = self.size(terminal.font_size, cx);
        let cursors = [
            ("Block", CursorStyle::Block),
            ("Underline", CursorStyle::Underline),
            ("Bar", CursorStyle::Bar),
        ];
        let set_cursor = |settings: &mut Settings, cursor| settings.terminal.cursor = cursor;
        let cursors = self.choices(&cursors, terminal.cursor, set_cursor, cx);
        let bells = [
            ("Off", Bell::Off),
            ("Flash", Bell::Flash),
            ("Sound", Bell::Sound),
        ];
        let set_bell = |settings: &mut Settings, bell| settings.terminal.bell = bell;
        let bells = self.choices(&bells, terminal.bell, set_bell, cx);
        let backspace = [("Delete", Backspace::Delete), ("Ctrl+H", Backspace::CtrlH)];
        let set_backspace = |settings: &mut Settings, sends| settings.keys.backspace = sends;
        let sends = cx.global::<Preferences>().keys().backspace;
        let backspace = self.choices(&backspace, sends, set_backspace, cx);
        let logs = cx.global::<Preferences>().log().every_connection;
        let logs = self.logs(logs, cx);
        let highlights = self.highlights(cx);
        let set_times = |settings: &mut Settings, on| settings.log.timestamps = on;
        let times = cx.global::<Preferences>().log().timestamps;
        let times = self.choices(&[("No", false), ("Yes", true)], times, set_times, cx);
        let downloads = self.downloads(cx);
        let tabs = [
            ("Connect again", TabsAtStart::Connect),
            ("Only open", TabsAtStart::Show),
            ("Start empty", TabsAtStart::None),
        ];
        let set_tabs = |settings: &mut Settings, tabs| settings.start.tabs = tabs;
        let at_start = cx.global::<Preferences>().start().tabs;
        let tabs = self.choices(&tabs, at_start, set_tabs, cx);
        let theme = cx.theme();
        let log_hint = match &self.log_name_error {
            Some(error) => div().text_color(theme.danger).child(error.clone()),
            None => hint(
                "{session}, {folder}, {address}, {date} and {time} are filled in. A / makes a \
                 folder.",
                cx,
            ),
        };
        let error = (self.font_error.clone()).map(|error| {
            let error = div().text_color(theme.danger).child(error);
            row("", cx).child(error)
        });
        div()
            .track_focus(&self.focus)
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
            .child(div().font_weight(FontWeight::SEMIBOLD).child("Terminal"))
            .child(row("Font", cx).child(small_input(&self.font, "Font")))
            .children(error)
            .child(row("", cx).child(fonts))
            .child(row("Text size", cx).child(size))
            .child(row("Cursor", cx).child(cursors))
            .child(row("Bell", cx).child(bells))
            .child(row("Backspace", cx).child(backspace))
            .child(row("Highlights", cx).child(highlights))
            .child(row("Session log", cx).child(logs))
            .child(row("Log name", cx).child(small_input(&self.log_name, "Log name")))
            .child(row("", cx).child(log_hint))
            .child(row("Time on lines", cx).child(times))
            .child(row("Downloads", cx).child(downloads))
            .child(row("Last tabs", cx).child(tabs))
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap_2()
                    .pt_2()
                    .border_t_1()
                    .border_color(theme.window_border)
                    .child(hint(
                        "Colors, your own highlights and more are in the file.",
                        cx,
                    ))
                    .child(
                        small_button("open-settings-file", "Open settings file")
                            .on_click(|_, _, cx| preferences::open_file(cx)),
                    ),
            )
    }
}
