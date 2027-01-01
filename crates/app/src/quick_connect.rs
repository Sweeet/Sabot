//! Quick Connect: opens a device by its address, or a shell on this computer, without saving it.
//! The same form edits saved sessions.

use std::time::Duration;

use engine::{
    DataBits, Enter, FlowControl, IdleText, InstalledShell, LocalEcho, LoginKey, Parity,
    SerialPort, ShellNamed, StopBits, installed_shells, serial_ports,
};
use gpui::{
    AnyElement, App, AppContext as _, Context, Div, ElementId, Entity, EventEmitter, FocusHandle,
    FontWeight, InteractiveElement as _, IntoElement, KeyDownEvent, MouseDownEvent,
    ParentElement as _, PathPromptOptions, Render, SharedString, StatefulInteractiveElement as _,
    Styled as _, Subscription, Window, div, prelude::FluentBuilder as _, px,
};
use gpui_kit::component::{
    ActiveTheme as _, Sizable as _,
    button::{Button, ButtonVariants as _},
    checkbox::Checkbox,
    input::{Input, InputEvent, InputState, Textarea, TextareaState},
    menu::{DropdownMenu as _, PopupMenuItem},
};
use settings::{Credential, SavedSession, new_id};

use crate::connection::{Connection, IDLE_MINUTES, Protocol, Settings, typed_path};
use crate::logins::Logins;
use crate::panel::small_button;
use crate::saved::Saved;
use crate::theme::TEXT_SIZE;
use crate::tree::folder_paths;
use crate::tree::sort_key;

pub enum QuickConnectEvent {
    Connect(Box<Connection>, Option<IdleText>),
    /// Edit what was typed as a new saved session.
    SaveAs(SavedSession),
    /// Keep the session that was edited.
    Save(SavedSession),
    Dismiss,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum KeyChoice {
    Agent,
    File,
    None,
}

/// What only saved sessions have.
struct Edited {
    session: SavedSession,
    is_new: bool,
    name: Entity<InputState>,
    notes: Entity<TextareaState>,
}

pub struct QuickConnect {
    /// `None` for Quick Connect itself.
    edited: Option<Edited>,
    focus: FocusHandle,
    /// What the buttons and boxes choose. The text fields are read when connecting.
    settings: Settings,
    key: KeyChoice,
    send_idle_text: bool,
    address: Entity<InputState>,
    port: Entity<InputState>,
    user: Entity<InputState>,
    key_file: Entity<InputState>,
    baud_rate: Entity<InputState>,
    idle_text: Entity<InputState>,
    idle_minutes: Entity<InputState>,
    /// `None` until they are found.
    shells: Option<Vec<InstalledShell>>,
    ports: Option<Result<Vec<SerialPort>, String>>,
    error: Option<SharedString>,
    _enter: Vec<Subscription>,
}

impl EventEmitter<QuickConnectEvent> for QuickConnect {}

impl QuickConnect {
    /// The address can be empty.
    pub fn new(address: &str, window: &mut Window, cx: &mut Context<Self>) -> Self {
        Self::with(Settings::default(), address, None, window, cx)
    }

    /// For a saved session, or one that will be.
    pub fn edit(
        session: SavedSession,
        is_new: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let name = cx.new(|cx| InputState::new(window, cx).default_value(session.name.clone()));
        let notes =
            cx.new(|cx| TextareaState::new(window, cx).default_value(session.notes.clone()));
        let (settings, address) = (Settings::from(&session.settings), session.address.clone());
        let edited = Edited {
            session,
            is_new,
            name: name.clone(),
            notes,
        };
        let form = Self::with(settings, &address, Some(edited), window, cx);
        name.update(cx, |name, cx| {
            name.focus(window, cx);
            name.select_all(window, cx);
        });
        form
    }

    fn with(
        settings: Settings,
        address: &str,
        edited: Option<Edited>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let (key, key_file) = match &settings.ssh.key {
            LoginKey::Agent => (KeyChoice::Agent, String::new()),
            LoginKey::None => (KeyChoice::None, String::new()),
            LoginKey::File(path) => (KeyChoice::File, path.to_string_lossy().into_owned()),
        };
        let port = settings.port.map(|port| port.to_string());
        let user = settings.user.clone().unwrap_or_default();
        let idle = settings.idle_text.as_ref();
        let (idle_text, idle_minutes) = match idle {
            Some(idle) => (
                escape(&String::from_utf8_lossy(&idle.text)),
                (idle.after.as_secs() / 60).to_string(),
            ),
            None => ("\\r".into(), IDLE_MINUTES.to_string()),
        };
        let baud_rate = settings.serial.baud_rate.to_string();
        let mut field = |placeholder: &'static str, value: &str| {
            let value = value.to_owned();
            cx.new(|cx| {
                InputState::new(window, cx)
                    .placeholder(placeholder)
                    .default_value(value)
            })
        };
        let address = field("", address);
        let port = field("", &port.unwrap_or_default());
        let user = field("Optional", &user);
        let key_file = field("OpenSSH or PPK file", &key_file);
        let baud_rate = field("", &baud_rate);
        let idle_text = field("", &idle_text);
        let idle_minutes = field("", &idle_minutes);
        let name = edited.as_ref().map(|edited| edited.name.clone());
        let enter = name
            .iter()
            .chain([
                &address,
                &port,
                &user,
                &key_file,
                &baud_rate,
                &idle_text,
                &idle_minutes,
            ])
            .map(|input| {
                cx.subscribe(input, |this, _, event, cx| match event {
                    InputEvent::PressEnter { .. } => this.accept(cx),
                    InputEvent::Change => {
                        this.error = None;
                        cx.notify();
                    }
                    _ => {}
                })
            })
            .collect();
        address.update(cx, |input, cx| input.focus(window, cx));

        // Both read files or ask the system, which can take a moment.
        let shells = cx.background_spawn(async { installed_shells() });
        cx.spawn(async move |this, cx| {
            let shells = shells.await;
            // This fails when the form has closed.
            let _ = this.update(cx, |this, cx| {
                this.shells = Some(shells);
                cx.notify();
            });
        })
        .detach();
        let protocol = settings.protocol;
        let mut form = Self {
            edited,
            focus: cx.focus_handle(),
            send_idle_text: settings.idle_text.is_some(),
            settings,
            key,
            address,
            port,
            user,
            key_file,
            baud_rate,
            idle_text,
            idle_minutes,
            shells: None,
            ports: None,
            error: None,
            _enter: enter,
        };
        form.choose_protocol(protocol, window, cx);
        form
    }

    /// Takes the keyboard back.
    pub fn focus(&self, window: &mut Window, cx: &mut Context<Self>) {
        self.address.update(cx, |input, cx| input.focus(window, cx));
    }

    /// It shows a saved session, instead of connecting once.
    pub fn is_editing(&self) -> bool {
        self.edited.is_some()
    }

    pub fn fail(&mut self, error: String, cx: &mut Context<Self>) {
        self.error = Some(error.into());
        cx.notify();
    }

    fn choose_protocol(&mut self, protocol: Protocol, window: &mut Window, cx: &mut Context<Self>) {
        self.settings.protocol = protocol;
        self.error = None;
        let (address, port) = match protocol {
            Protocol::Ssh => ("192.0.2.1 or user@host:port", "22"),
            Protocol::Telnet => ("192.0.2.1 or host:port", "23"),
            Protocol::Serial if cfg!(windows) => ("COM3", ""),
            Protocol::Serial => ("/dev/ttyUSB0", ""),
        };
        self.address.update(cx, |input, cx| {
            input.set_placeholder(address, window, cx);
            input.focus(window, cx);
        });
        self.port
            .update(cx, |input, cx| input.set_placeholder(port, window, cx));
        if protocol == Protocol::Serial {
            self.find_ports(cx);
        }
        cx.notify();
    }

    fn find_ports(&mut self, cx: &mut Context<Self>) {
        let ports = cx.background_spawn(async { serial_ports() });
        cx.spawn(async move |this, cx| {
            let ports = ports.await.map_err(|error| error.to_string());
            // This fails when the form has closed.
            let _ = this.update(cx, |this, cx| {
                this.ports = Some(ports);
                cx.notify();
            });
        })
        .detach();
    }

    /// Connects, or keeps the session that is edited.
    fn accept(&mut self, cx: &mut Context<Self>) {
        let event = match self.edited {
            Some(_) => self.session(cx).map(QuickConnectEvent::Save),
            None => self
                .connection(cx)
                .map(|(connection, idle)| QuickConnectEvent::Connect(Box::new(connection), idle)),
        };
        match event {
            Ok(event) => cx.emit(event),
            Err(error) => self.fail(error, cx),
        }
    }

    fn save_as(&mut self, cx: &mut Context<Self>) {
        match self.session(cx) {
            Ok(session) => cx.emit(QuickConnectEvent::SaveAs(session)),
            Err(error) => self.fail(error, cx),
        }
    }

    fn connection(&self, cx: &App) -> Result<(Connection, Option<IdleText>), String> {
        let settings = self.typed_settings(cx)?;
        let connection = settings.connect_to(&self.address.read(cx).value())?;
        Ok((connection, settings.idle_text))
    }

    /// What was typed, for the sessions file.
    fn session(&self, cx: &App) -> Result<SavedSession, String> {
        let mut settings = self.typed_settings(cx)?;
        let address = settings.take_from_address(&self.address.read(cx).value())?;
        let mut session = match &self.edited {
            Some(edited) => SavedSession {
                name: edited.name.read(cx).value().trim().into(),
                notes: edited.notes.read(cx).value().trim().into(),
                ..edited.session.clone()
            },
            None => SavedSession {
                id: new_id(),
                ..SavedSession::default()
            },
        };
        if session.name.is_empty() {
            session.name = address.clone();
        }
        session.address = address;
        session.settings = settings.to_saved();
        Ok(session)
    }

    fn typed_settings(&self, cx: &App) -> Result<Settings, String> {
        let text = |input: &Entity<InputState>| input.read(cx).value().trim().to_owned();
        let filled = |input| Some(text(input)).filter(|text| !text.is_empty());
        let mut settings = self.settings.clone();
        if settings.protocol == Protocol::Serial {
            settings.serial.baud_rate = (text(&self.baud_rate).parse().ok())
                .filter(|baud| *baud >= 50)
                .ok_or("The speed is a number, such as 9600.")?;
        } else if let Some(port) = filled(&self.port) {
            let port = port.parse().ok().filter(|port| *port != 0);
            settings.port = Some(port.ok_or("The port is a number from 1 to 65535.")?);
        } else {
            settings.port = None;
        }
        settings.user = filled(&self.user);
        settings.ssh.key = match self.key {
            KeyChoice::Agent => LoginKey::Agent,
            KeyChoice::None => LoginKey::None,
            // The field is hidden for other protocols.
            KeyChoice::File if settings.protocol != Protocol::Ssh => LoginKey::default(),
            KeyChoice::File => {
                let file = filled(&self.key_file).ok_or("Choose the key file.")?;
                LoginKey::File(typed_path(&file))
            }
        };
        if self.send_idle_text {
            let minutes = text(&self.idle_minutes).parse().ok();
            let minutes: u64 = minutes
                .filter(|minutes| (1..=1440).contains(minutes))
                .ok_or("The idle time is a number of minutes from 1 to 1440.")?;
            // Spaces count here.
            let text = self.idle_text.read(cx).value();
            settings.idle_text = Some(IdleText {
                after: Duration::from_secs(minutes * 60),
                text: unescape(&text)?.into_bytes(),
            });
        } else {
            settings.idle_text = None;
        }
        Ok(settings)
    }

    fn browse_for_key(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let chosen = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: Some("Choose".into()),
        });
        cx.spawn_in(window, async move |this, cx| {
            // The outer error means that the window is closing.
            let Ok(chosen) = chosen.await else {
                return;
            };
            // This fails when the form has closed.
            let _ = this.update_in(cx, |this, window, cx| match chosen {
                Ok(Some(paths)) => {
                    if let Some(path) = paths.first() {
                        let path = path.to_string_lossy().into_owned();
                        (this.key_file).update(cx, |input, cx| input.set_value(path, window, cx));
                        this.error = None;
                        cx.notify();
                    }
                }
                Ok(None) => {}
                // Some Linux desktops have none.
                Err(_) => this.fail("No file picker opened. Type the path instead.".into(), cx),
            });
        })
        .detach();
    }

    fn open_shell(&mut self, name: &str, cx: &mut Context<Self>) {
        let shell = Connection::ShellNamed(ShellNamed(name.into()));
        cx.emit(QuickConnectEvent::Connect(Box::new(shell), None));
    }

    fn key_down(&mut self, event: &KeyDownEvent, _: &mut Window, cx: &mut Context<Self>) {
        if event.keystroke.key == "escape" {
            cx.emit(QuickConnectEvent::Dismiss);
            cx.stop_propagation();
        }
        // It was handled, and would now replace selected text.
        if event.keystroke.key == "enter" {
            cx.stop_propagation();
        }
    }

    fn mouse_down_outside(
        &mut self,
        event: &MouseDownEvent,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // A click beside the form must not throw away what was edited.
        if self.edited.is_some() {
            return;
        }
        // The title bar moves the window, and its box closes this by itself.
        if event.position.y > crate::workspace::TITLE_BAR_HEIGHT {
            cx.emit(QuickConnectEvent::Dismiss);
        }
    }

    /// A row of buttons of which one is chosen.
    fn choice<T: Copy + PartialEq + 'static>(
        &self,
        id: &'static str,
        options: &[(&'static str, T)],
        chosen: T,
        choose: impl Fn(&mut Self, T, &mut Window, &mut Context<Self>) + Copy + 'static,
        cx: &mut Context<Self>,
    ) -> Div {
        let buttons = options.iter().enumerate().map(|(index, &(label, value))| {
            choice_button((id, index), label, value == chosen, cx).on_click(cx.listener(
                move |this, _, window, cx| {
                    choose(this, value, window, cx);
                    cx.notify();
                },
            ))
        });
        div().flex().flex_wrap().gap_1().children(buttons)
    }

    fn ssh_rows(&self, cx: &mut Context<Self>) -> Vec<Div> {
        let opens = self.choice(
            "opens",
            &[("Terminal", false), ("Files only", true)],
            self.settings.files_only,
            |this, files_only, _, _| this.settings.files_only = files_only,
            cx,
        );
        let old_algorithms = Checkbox::new("old-algorithms")
            .label("Allow old algorithms")
            .checked(self.settings.ssh.old_algorithms)
            .xsmall()
            .text_size(TEXT_SIZE)
            .on_change(cx.listener(|this, checked, _, cx| {
                this.settings.ssh.old_algorithms = *checked;
                cx.notify();
            }));
        let keys = [
            ("From agent", KeyChoice::Agent),
            ("File", KeyChoice::File),
            ("None", KeyChoice::None),
        ];
        let choose = |this: &mut Self, key, window: &mut Window, cx: &mut Context<Self>| {
            this.key = key;
            this.error = None;
            if key == KeyChoice::File {
                (this.key_file).update(cx, |input, cx| input.focus(window, cx));
            }
        };
        let keys = self.choice("key", &keys, self.key, choose, cx);
        let key_detail = match self.key {
            KeyChoice::File => {
                row("", cx)
                    .child(small_input(&self.key_file, "Key file"))
                    .child(small_button("browse", "Browse").on_click(
                        cx.listener(|this, _, window, cx| this.browse_for_key(window, cx)),
                    ))
            }
            KeyChoice::Agent => row("", cx).child(hint(
                if cfg!(windows) {
                    "Tries the keys in Pageant and the Windows OpenSSH agent, then asks for a \
                     password."
                } else {
                    "Tries the keys in your SSH agent, then asks for a password."
                },
                cx,
            )),
            KeyChoice::None => row("", cx).child(hint(
                "For devices that only take a password, or that hang up after a few wrong keys.",
                cx,
            )),
        };
        let about_user = match self.credential(cx).and_then(|credential| credential.user) {
            Some(user) => format!("The credential logs in as \"{user}\" instead."),
            None => "If empty, you are asked. Some devices accept any name.".into(),
        };
        vec![
            row("Port", cx).child(small_input(&self.port, "Port").w(px(80.))),
            row("User name", cx).child(small_input(&self.user, "User name")),
            row("", cx).child(hint(about_user, cx)),
            row("Credential", cx).child(self.credentials(cx)),
            row("Key", cx).child(keys),
            key_detail,
            row("Opens", cx).child(opens),
            row("", cx).child(old_algorithms),
        ]
    }

    fn credential(&self, cx: &App) -> Option<Credential> {
        let credentials = cx.global::<Logins>().credentials();
        credentials
            .get(self.settings.credential.as_deref()?)
            .cloned()
    }

    /// A menu with the saved credentials.
    fn credentials(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let label = match (&self.settings.credential, self.credential(cx)) {
            (None, _) => "None".into(),
            (Some(_), Some(credential)) => credential.name,
            (Some(_), None) => "Deleted".into(),
        };
        let this = cx.weak_entity();
        Button::new("credential")
            .label(label)
            .dropdown_caret(true)
            .xsmall()
            .h(px(22.))
            .px_2()
            .dropdown_menu(move |menu, _, cx| {
                let credentials = cx.global::<Logins>().credentials().clone();
                let mut all: Vec<_> = credentials.all.iter().collect();
                all.sort_by_cached_key(|credential| sort_key(&credential.name));
                let item = |label: String, credential: Option<String>| {
                    let this = this.clone();
                    PopupMenuItem::new(label).on_click(move |_, _, cx| {
                        // This fails when the form has closed.
                        let _ = this.update(cx, |this, cx| {
                            this.settings.credential = credential.clone();
                            cx.notify();
                        });
                    })
                };
                let menu = menu.scrollable(true).max_h(px(320.));
                let menu = menu.item(item("None".into(), None));
                if all.is_empty() {
                    let add = PopupMenuItem::new("Add one with the key button on the left");
                    return menu.item(add.disabled(true));
                }
                all.into_iter().fold(menu, |menu, credential| {
                    menu.item(item(credential.name.clone(), Some(credential.id.clone())))
                })
            })
    }

    fn telnet_rows(&self, cx: &mut Context<Self>) -> Vec<Div> {
        let echo = [
            ("Automatic", LocalEcho::Auto),
            ("On", LocalEcho::On),
            ("Off", LocalEcho::Off),
        ];
        let echo = self.choice(
            "echo",
            &echo,
            self.settings.local_echo,
            |this, echo, _, _| this.settings.local_echo = echo,
            cx,
        );
        let enter = [
            ("CR", Enter::CarriageReturn),
            ("CR LF", Enter::WithLineFeed),
        ];
        let enter = self.choice(
            "enter",
            &enter,
            self.settings.enter,
            |this, enter, _, _| this.settings.enter = enter,
            cx,
        );
        vec![
            row("Port", cx).child(small_input(&self.port, "Port").w(px(80.))),
            row("Local echo", cx).child(echo),
            row("", cx).child(hint("Turn it on if you can't see what you type.", cx)),
            row("Enter sends", cx).child(enter),
        ]
    }

    fn serial_rows(&self, cx: &mut Context<Self>) -> Vec<Div> {
        let serial = self.settings.serial;
        let data_bits = [
            ("5", DataBits::Five),
            ("6", DataBits::Six),
            ("7", DataBits::Seven),
            ("8", DataBits::Eight),
        ];
        let data_bits = self.choice(
            "data-bits",
            &data_bits,
            serial.data_bits,
            |this, bits, _, _| this.settings.serial.data_bits = bits,
            cx,
        );
        let parity = [
            ("None", Parity::None),
            ("Even", Parity::Even),
            ("Odd", Parity::Odd),
        ];
        let parity = self.choice(
            "parity",
            &parity,
            serial.parity,
            |this, parity, _, _| this.settings.serial.parity = parity,
            cx,
        );
        let stop_bits = [("1", StopBits::One), ("2", StopBits::Two)];
        let stop_bits = self.choice(
            "stop-bits",
            &stop_bits,
            serial.stop_bits,
            |this, bits, _, _| this.settings.serial.stop_bits = bits,
            cx,
        );
        let flow_control = [
            ("None", FlowControl::None),
            ("Hardware", FlowControl::Hardware),
            ("Software", FlowControl::Software),
        ];
        let flow_control = self.choice(
            "flow-control",
            &flow_control,
            serial.flow_control,
            |this, flow, _, _| this.settings.serial.flow_control = flow,
            cx,
        );
        vec![
            row("", cx).child(self.found_ports(cx)),
            row("Speed", cx).child(small_input(&self.baud_rate, "Speed").w(px(80.))),
            row("Data bits", cx).child(data_bits),
            row("Parity", cx).child(parity),
            row("Stop bits", cx).child(stop_bits),
            row("Flow control", cx).child(flow_control),
        ]
    }

    fn found_ports(&self, cx: &mut Context<Self>) -> AnyElement {
        let ports = match &self.ports {
            None => return hint("Looking for ports", cx).into_any_element(),
            Some(Err(error)) => {
                let error = format!("Could not list the ports: {error}");
                return hint(error, cx).into_any_element();
            }
            Some(Ok(ports)) if ports.is_empty() => {
                return hint("This computer has no serial ports right now.", cx).into_any_element();
            }
            Some(Ok(ports)) => ports,
        };
        let typed = self.address.read(cx).value();
        let buttons: Vec<_> = (ports.iter().enumerate())
            .map(|(index, port)| {
                let name = port.name.clone();
                let chosen = *typed == *name;
                choice_button(("port", index), port.label.clone(), chosen, cx).on_click(
                    cx.listener(move |this, _, window, cx| {
                        let name = name.clone();
                        (this.address).update(cx, |input, cx| input.set_value(name, window, cx));
                        this.error = None;
                        cx.notify();
                    }),
                )
            })
            .collect();
        div()
            .flex()
            .flex_wrap()
            .gap_1()
            .children(buttons)
            .into_any_element()
    }

    fn idle_rows(&self, cx: &mut Context<Self>) -> Vec<Div> {
        let check = Checkbox::new("send-idle-text")
            .label("Send text when idle")
            .checked(self.send_idle_text)
            .xsmall()
            .text_size(TEXT_SIZE)
            .on_change(cx.listener(|this, checked, _, cx| {
                this.send_idle_text = *checked;
                cx.notify();
            }));
        let check = row("", cx).child(check);
        if !self.send_idle_text {
            return vec![check];
        }
        let minutes = div()
            .flex()
            .items_center()
            .gap_2()
            .child(small_input(&self.idle_text, "Text to send").w(px(90.)))
            .child("after")
            .child(small_input(&self.idle_minutes, "Minutes").w(px(50.)))
            .child("minutes without typing");
        vec![
            check,
            row("Send", cx).child(minutes),
            row("", cx).child(hint(
                "For devices that log out idle users. \\r is Enter. It can land in a command \
                 you have half typed.",
                cx,
            )),
        ]
    }

    fn reconnect_row(&self, cx: &mut Context<Self>) -> Div {
        let check = Checkbox::new("auto-reconnect")
            .label("Reconnect when the connection is lost")
            .checked(self.settings.auto_reconnect)
            .xsmall()
            .text_size(TEXT_SIZE)
            .on_change(cx.listener(|this, checked, _, cx| {
                this.settings.auto_reconnect = *checked;
                cx.notify();
            }));
        row("", cx).child(check)
    }

    /// The name, the folder and the notes of a saved session.
    fn edited_rows(&self, edited: &Edited, cx: &mut Context<Self>) -> (Vec<Div>, Div) {
        let sessions = cx.global::<Saved>().sessions().clone();
        let path = |id: &str| sessions.path(id).join(" / ");
        let chosen = (edited.session.folder.as_deref())
            .map(path)
            .filter(|path| !path.is_empty());
        let this = cx.weak_entity();
        let folder = Button::new("folder")
            .label(chosen.unwrap_or_else(|| "None".into()))
            .dropdown_caret(true)
            .xsmall()
            .h(px(22.))
            .px_2()
            .dropdown_menu(move |menu, _, cx| {
                let folders = folder_paths(cx.global::<Saved>().sessions());
                let item = |label: String, folder: Option<String>| {
                    let this = this.clone();
                    PopupMenuItem::new(label).on_click(move |_, _, cx| {
                        // This fails when the form has closed.
                        let _ = this.update(cx, |this, cx| {
                            if let Some(edited) = &mut this.edited {
                                edited.session.folder = folder.clone();
                                cx.notify();
                            }
                        });
                    })
                };
                let menu = menu.scrollable(true).max_h(px(320.));
                (folders.into_iter()).fold(menu.item(item("None".into(), None)), |menu, folder| {
                    menu.item(item(folder.0, Some(folder.1)))
                })
            });
        let top = vec![
            row("Name", cx).child(small_input(&edited.name, "Name")),
            row("Folder", cx).child(folder),
        ];
        let notes = Textarea::new(&edited.notes)
            .h(px(64.))
            .text_size(TEXT_SIZE)
            .aria_label("Notes");
        let notes = row("Notes", cx).items_start().child(notes);
        (top, notes)
    }

    fn shells(&self, cx: &mut Context<Self>) -> Div {
        let list = match &self.shells {
            None => return div().child(hint("Looking for shells", cx)),
            Some(shells) => shells,
        };
        let buttons = list.iter().enumerate().map(|(index, shell)| {
            let name = shell.name.clone();
            Button::new(("shell", index))
                .label(name.clone())
                .xsmall()
                .h(px(22.))
                .px_2()
                .on_click(cx.listener(move |this, _, _, cx| this.open_shell(&name, cx)))
        });
        div().flex().flex_wrap().gap_1().children(buttons)
    }
}

/// The opposite of [`unescape`].
fn escape(text: &str) -> String {
    (text.replace('\\', "\\\\"))
        .replace('\r', "\\r")
        .replace('\n', "\\n")
        .replace('\t', "\\t")
}

/// `\r`, `\n`, `\t` and `\\` in text that the user typed.
fn unescape(text: &str) -> Result<String, String> {
    let mut result = String::new();
    let mut chars = text.chars();
    while let Some(char) = chars.next() {
        result.push(match char {
            '\\' => match chars.next() {
                Some('r') => '\r',
                Some('n') => '\n',
                Some('t') => '\t',
                Some('\\') => '\\',
                _ => return Err("In the idle text, use \\r, \\n, \\t or \\\\.".into()),
            },
            char => char,
        });
    }
    if result.is_empty() {
        return Err("Type the text to send when idle.".into());
    }
    Ok(result)
}

pub fn choice_button(
    id: impl Into<ElementId>,
    label: impl Into<SharedString>,
    chosen: bool,
    cx: &App,
) -> Button {
    let accent = cx.theme().ring;
    Button::new(id)
        .label(label)
        .xsmall()
        .h(px(22.))
        .px_2()
        .toggled(chosen)
        .when(chosen, |button| {
            button
                .bg(accent.opacity(0.25))
                .border_1()
                .border_color(accent)
        })
}

pub fn row(label: &'static str, cx: &App) -> Div {
    let quiet = cx.theme().muted_foreground;
    let label = div().w(px(84.)).flex_none().text_color(quiet).child(label);
    div().flex().items_center().gap_2().child(label)
}

pub fn hint(text: impl Into<SharedString>, cx: &App) -> Div {
    div()
        .min_w_0()
        .text_size(px(11.))
        .text_color(cx.theme().muted_foreground)
        .child(text.into())
}

pub fn small_input(input: &Entity<InputState>, label: &'static str) -> Input {
    Input::new(input)
        .xsmall()
        .h(px(24.))
        .text_size(TEXT_SIZE)
        .aria_label(label)
}

impl Render for QuickConnect {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let protocol = self.settings.protocol;
        let protocols = [
            ("SSH", Protocol::Ssh),
            ("Telnet", Protocol::Telnet),
            ("Serial", Protocol::Serial),
        ];
        let protocols = self.choice("protocol", &protocols, protocol, Self::choose_protocol, cx);
        let (address, rows) = match protocol {
            Protocol::Ssh => ("Address", self.ssh_rows(cx)),
            Protocol::Telnet => ("Address", self.telnet_rows(cx)),
            Protocol::Serial => ("Port", self.serial_rows(cx)),
        };
        // The only one until task 2.11.
        let template = (self.edited.is_none())
            .then(|| row("Template", cx).child(choice_button("template", "Default", true, cx)));
        let accept = match self.edited {
            Some(_) => small_button("save", "Save"),
            None => small_button("connect", "Connect"),
        };
        let accept = accept
            .primary()
            .on_click(cx.listener(|this, _, _, cx| this.accept(cx)));
        let other = match self.edited {
            Some(_) => small_button("cancel", "Cancel")
                .on_click(cx.listener(|_, _, _, cx| cx.emit(QuickConnectEvent::Dismiss))),
            None => small_button("save-as", "Save")
                .on_click(cx.listener(|this, _, _, cx| this.save_as(cx))),
        };
        let (top, notes) = match &self.edited {
            Some(edited) => {
                let heading = match edited.is_new {
                    true => "New session",
                    false => "Edit session",
                };
                let heading = div().font_weight(FontWeight::SEMIBOLD).child(heading);
                let (rows, notes) = self.edited_rows(edited, cx);
                (std::iter::once(heading).chain(rows).collect(), Some(notes))
            }
            None => (vec![], None),
        };
        // An unsaved connection has "Keep trying" in its tab.
        let reconnect = self.edited.is_some().then(|| self.reconnect_row(cx));
        let shells = self.edited.is_none().then(|| {
            div()
                .flex()
                .flex_col()
                .gap_2()
                .pt_2()
                .border_t_1()
                .border_color(cx.theme().window_border)
                .child(
                    div()
                        .font_weight(FontWeight::SEMIBOLD)
                        .child("On this computer"),
                )
                .child(self.shells(cx))
        });
        let rows: Vec<Div> = rows
            .into_iter()
            .chain(self.idle_rows(cx))
            .chain(reconnect)
            .chain(notes)
            .collect();
        let theme = cx.theme();
        let error = (self.error.clone())
            .map(|error| {
                div()
                    .flex_1()
                    .min_w_0()
                    .text_color(theme.danger)
                    .child(error)
            })
            .unwrap_or_else(|| div().flex_1());
        div()
            .id("quick-connect")
            .track_focus(&self.focus)
            .occlude()
            .on_key_down(cx.listener(Self::key_down))
            .on_mouse_down_out(cx.listener(Self::mouse_down_outside))
            .w(px(460.))
            .max_h_full()
            .overflow_y_scroll()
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
            .children(top)
            .child(row(address, cx).child(small_input(&self.address, address)))
            .children(template)
            .child(row("Protocol", cx).child(protocols))
            .children(rows)
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(error)
                    .child(other)
                    .child(accept),
            )
            .children(shells)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn idle_text_can_hold_keys() {
        for text in ["show clock\r", " \\\t\n", "\\r"] {
            assert_eq!(unescape(&escape(text)).unwrap(), text);
        }
        assert_eq!(unescape(r"show clock\r").unwrap(), "show clock\r");
        assert_eq!(unescape(r" \\\t").unwrap(), " \\\t");
        for text in ["", "\\", r"\x"] {
            assert!(unescape(text).is_err(), "{text:?}");
        }
    }
}
