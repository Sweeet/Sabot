//! Quick Connect: opens a device by its address with the settings of a template, or a shell on this
//! computer. The same form edits saved sessions, one or several, the folders they get settings from,
//! and templates.

use std::collections::{HashMap, HashSet};
use std::ops::RangeInclusive;
use std::rc::Rc;
use std::sync::Arc;

use engine::{InstalledShell, SerialPort, ShellNamed, installed_shells, serial_ports};
use gpui::{
    AnyElement, App, AppContext as _, Context, Div, ElementId, Entity, EventEmitter, FocusHandle,
    FontWeight, InteractiveElement as _, IntoElement, KeyDownEvent, MouseDownEvent,
    ParentElement as _, PathPromptOptions, Render, SharedString, StatefulInteractiveElement as _,
    Styled as _, Subscription, Window, div, prelude::FluentBuilder as _, px,
};
use gpui_kit::component::{
    ActiveTheme as _, Icon, IconName, Sizable as _,
    button::{Button, ButtonVariants as _},
    checkbox::Checkbox,
    input::{Input, InputEvent, InputState, Textarea, TextareaState},
    menu::{DropdownMenu as _, PopupMenuItem},
};
use settings::{
    Backspace, Color, Credential, Echo, EnterKey, Flow, Folder, KeyFrom, Mark, ParityBit, Paste,
    Protocol, SavedSession, SavedStep, SessionSettings, Sessions, Setting, Template, Terminal,
    new_id,
};

use crate::connection::{AddressParts, Connection, Settings};
use crate::form_values::{Edit, Editing, Source, Values};
use crate::jump_picker::{JumpPicker, JumpPickerEvent};
use crate::library;
use crate::logins::Logins;
use crate::mark;
use crate::opening::{Opening, log_in_as};
use crate::panel::small_button;
use crate::preferences::{self, Preferences};
use crate::saved::Saved;
use crate::step_rows::{StepRows, StepRowsEvent};
use crate::template_picker::{TemplatePicker, TemplatePickerEvent};
use crate::theme::{self, TEXT_SIZE};
use crate::tree::folder_paths;
use crate::tree::sort_key;

pub enum QuickConnectEvent {
    /// A saved session in it is new, and has to be kept.
    Connect(Box<Opening>),
    /// Keep what was edited.
    Save(Box<Edit>),
    Dismiss,
}

/// What only the editor has.
struct Edited {
    what: Editing,
    name: Entity<InputState>,
    notes: Entity<TextareaState>,
    /// What is chosen now, and `None` while several sessions are in different ones.
    folder: Option<Option<String>>,
    moved: bool,
    page: Page,
}

/// What only Quick Connect has.
struct Quick {
    template: Template,
    picker: Entity<TemplatePicker>,
    /// Keep it as a session too, with this ID, name and folder.
    save: bool,
    id: String,
    name: Entity<InputState>,
    folder: Option<String>,
    _picked: Subscription,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Page {
    Connection,
    Logon,
    Terminal,
}

pub struct QuickConnect {
    /// There is either this or the next one.
    edited: Option<Edited>,
    quick: Option<Quick>,
    focus: FocusHandle,
    values: Values,
    address: Entity<InputState>,
    /// The settings that are typed. Each is empty unless it is set here.
    fields: HashMap<Setting, Entity<InputState>>,
    /// `None` until they are found.
    shells: Option<Vec<InstalledShell>>,
    ports: Option<Result<Vec<SerialPort>, String>>,
    fonts: Option<Vec<String>>,
    /// Only in the editor.
    steps: Option<(Entity<StepRows>, Subscription)>,
    /// The box that finds a jump host, while it is open.
    picking: Option<(Entity<JumpPicker>, Subscription)>,
    error: Option<SharedString>,
    _typed: Vec<Subscription>,
}

/// The settings that are typed, in the order of the form.
const TYPED: [Setting; 14] = [
    Setting::Port,
    Setting::User,
    Setting::KeyFile,
    Setting::BaudRate,
    Setting::IdleText,
    Setting::IdleMinutes,
    Setting::TerminalName,
    Setting::PasteCharacterDelay,
    Setting::PasteLineDelay,
    Setting::Font,
    Setting::FontSize,
    Setting::Background,
    Setting::Text,
    Setting::Cursor,
];

impl EventEmitter<QuickConnectEvent> for QuickConnect {}

impl QuickConnect {
    /// The address can be empty.
    pub fn new(
        template: Template,
        address: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let picker = cx.new(|cx| TemplatePicker::new(template.clone(), window, cx));
        let picked = cx.subscribe_in(&picker, window, |this, _, event, window, cx| match event {
            TemplatePickerEvent::Chosen(template) => this.use_template(template, window, cx),
            TemplatePickerEvent::Leave => this.focus(window, cx),
        });
        let quick = Quick {
            template,
            picker,
            save: false,
            id: new_id(),
            name: cx.new(|cx| InputState::new(window, cx).placeholder("The address")),
            folder: None,
            _picked: picked,
        };
        let entry = (SessionSettings::default(), None);
        let mut form = Self::with([entry], address, None, Some(quick), window, cx);
        form.start_from_template(window, cx);
        form
    }

    /// Takes another template. What was typed stays.
    fn use_template(&mut self, template: &Template, window: &mut Window, cx: &mut Context<Self>) {
        let all = cx.global::<Saved>().sessions().clone();
        // It says how to connect, so the one that was chosen before is for something else.
        self.values.forget(Setting::Protocol, &all);
        if let Some(quick) = &mut self.quick {
            quick.template = template.clone();
        }
        self.start_from_template(window, cx);
    }

    /// Fills in what the template has, except where something was typed.
    fn start_from_template(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(quick) = &self.quick else {
            return;
        };
        let all = cx.global::<Saved>().sessions().clone();
        let mut own = quick.template.settings.clone();
        let usual = own.protocol.unwrap_or_default();
        own.protocol = Some(usual);
        let touched = self.values.is_touched_and_set(Setting::Protocol);
        if touched && self.protocol() != usual {
            // A port only makes sense for one protocol.
            own.port = None;
        }
        self.values.start_from(own, &all);
        for (setting, input) in &self.fields {
            if self.values.is_touched(*setting) {
                continue;
            }
            let text = match (setting, self.credential(cx)) {
                // This is who logs in.
                (Setting::User, Some(Credential { user, .. })) if user.is_some() => user,
                _ if self.values.is_own(*setting) => written(*setting, self.values.shown()),
                _ => None,
            };
            let text = text.unwrap_or_default();
            input.update(cx, |input, cx| input.set_value(text, window, cx));
        }
        self.error = None;
        if self.protocol() == Protocol::Serial && self.ports.is_none() {
            self.find_ports(cx);
        }
        self.update_fields(window, cx);
    }

    pub fn edit(what: Editing, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let all = cx.global::<Saved>().sessions().clone();
        let (name, notes, address) = match &what {
            Editing::Session { session, .. } => {
                (&*session.name, &*session.notes, &*session.address)
            }
            Editing::Folder(folder) => (&*folder.name, "", ""),
            Editing::Template { template, .. } => (&*template.name, "", ""),
            Editing::Sessions(_) => ("", "", ""),
        };
        let (name, notes) = (name.to_owned(), notes.to_owned());
        let name = cx.new(|cx| InputState::new(window, cx).default_value(name));
        let notes = cx.new(|cx| TextareaState::new(window, cx).default_value(notes));
        let entries: Vec<_> = match &what {
            Editing::Session { session, .. } => {
                vec![(session.settings.clone(), session.folder.clone())]
            }
            Editing::Folder(folder) => vec![(folder.settings.clone(), folder.parent.clone())],
            Editing::Template { template, .. } => vec![(template.settings.clone(), None)],
            Editing::Sessions(ids) => (all.sessions.iter())
                .filter(|session| ids.contains(&session.id))
                .map(|session| (session.settings.clone(), session.folder.clone()))
                .collect(),
        };
        let first = entries.first().map(|(_, folder)| folder.clone());
        let folder = first.filter(|first| entries.iter().all(|(_, folder)| folder == first));
        let edited = Edited {
            what: what.clone(),
            name: name.clone(),
            notes,
            folder,
            moved: false,
            page: Page::Connection,
        };
        let form = Self::with(entries, address, Some(edited), None, window, cx);
        if matches!(what, Editing::Sessions(_)) {
            form.focus.focus(window, cx);
        } else {
            name.update(cx, |name, cx| {
                name.focus(window, cx);
                name.select_all(window, cx);
            });
        }
        form
    }

    fn with(
        entries: impl IntoIterator<Item = (SessionSettings, Option<String>)>,
        address: &str,
        edited: Option<Edited>,
        quick: Option<Quick>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let all = cx.global::<Saved>().sessions().clone();
        let usual = [true, false].map(|serial| usual(serial, cx));
        let values = Values::new(entries, usual, &all);
        let address = address.to_owned();
        let address = cx.new(|cx| InputState::new(window, cx).default_value(address));
        let fields: HashMap<_, _> = TYPED
            .into_iter()
            .map(|setting| {
                let own = values.is_own(setting) && !values.is_several(setting);
                let text = own.then(|| written(setting, values.shown())).flatten();
                let text = text.unwrap_or_default();
                let input = cx.new(|cx| InputState::new(window, cx).default_value(text));
                (setting, input)
            })
            .collect();
        let mut typed: Vec<_> = (fields.iter())
            .map(|(setting, input)| {
                let setting = *setting;
                cx.subscribe_in(
                    input,
                    window,
                    move |this, _, event, window, cx| match event {
                        InputEvent::PressEnter { .. } => this.accept(cx),
                        InputEvent::Change => this.typed(setting, window, cx),
                        _ => {}
                    },
                )
            })
            .collect();
        let name = (edited.as_ref().map(|edited| &edited.name))
            .or_else(|| quick.as_ref().map(|quick| &quick.name));
        typed.extend(name.into_iter().chain([&address]).map(|input| {
            cx.subscribe(input, |this, _, event, cx| match event {
                InputEvent::PressEnter { .. } => this.accept(cx),
                InputEvent::Change => {
                    this.error = None;
                    cx.notify();
                }
                _ => {}
            })
        }));
        address.update(cx, |input, cx| input.focus(window, cx));

        let mut form = Self {
            edited,
            quick,
            focus: cx.focus_handle(),
            values,
            address,
            fields,
            shells: None,
            ports: None,
            fonts: None,
            steps: None,
            picking: None,
            error: None,
            _typed: typed,
        };
        form.add_steps(window, cx);
        form.look_around(cx);
        form.update_fields(window, cx);
        if form.values.protocols() == [Protocol::Serial] {
            form.find_ports(cx);
        }
        form
    }

    fn add_steps(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.is_editing() {
            return;
        }
        let steps = self.values.shown().logon_steps.clone().unwrap_or_default();
        let steps = cx.new(|cx| StepRows::new(&steps, window, cx));
        let events = cx.subscribe_in(&steps, window, |this, steps, event, window, cx| {
            match event {
                StepRowsEvent::Accept => this.accept(cx),
                StepRowsEvent::Changed => {
                    // A mistake is reported when the form is accepted.
                    let steps = steps.read(cx).steps(cx);
                    let steps = steps.unwrap_or_else(|_| vec![SavedStep::default()]);
                    let counts = !steps.is_empty() || this.none_is_a_choice(Setting::LogonSteps);
                    let chosen = SessionSettings {
                        logon_steps: counts.then_some(steps),
                        ..SessionSettings::default()
                    };
                    this.set(Setting::LogonSteps, &chosen, window, cx);
                }
            }
        });
        self.steps = Some((steps, events));
    }

    /// After the folder's may have become the ones that count.
    fn update_steps(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some((steps, _)) = &self.steps
            && !self.values.is_touched_and_set(Setting::LogonSteps)
        {
            let shown = self.values.shown().logon_steps.clone().unwrap_or_default();
            steps.update(cx, |steps, cx| steps.show(&shown, window, cx));
        }
    }

    /// Finds the shells, or the fonts that a session can have. Both read files or ask the system,
    /// which can take a moment.
    fn look_around(&self, cx: &mut Context<Self>) {
        if self.is_editing() {
            cx.spawn(async move |this, cx| {
                let fonts = preferences::installed_fonts(cx).await;
                // This fails when the form has closed.
                let _ = this.update(cx, |this, _| this.fonts = Some(fonts));
            })
            .detach();
            return;
        }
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
    }

    /// Takes the keyboard back.
    pub fn focus(&self, window: &mut Window, cx: &mut Context<Self>) {
        self.address.update(cx, |input, cx| input.focus(window, cx));
    }

    /// It shows something that is saved, instead of connecting once.
    pub fn is_editing(&self) -> bool {
        self.edited.is_some()
    }

    fn edits_folder(&self) -> bool {
        let edited = self.edited.as_ref();
        edited.is_some_and(|edited| matches!(edited.what, Editing::Folder(_)))
    }

    /// Whether there is one address to type.
    fn has_address(&self) -> bool {
        let edited = self.edited.as_ref();
        edited.is_none_or(|edited| matches!(edited.what, Editing::Session { .. }))
    }

    pub fn fail(&mut self, error: String, cx: &mut Context<Self>) {
        self.error = Some(error.into());
        cx.notify();
    }

    /// The protocols that there are rows for. Sessions in a folder can use any.
    fn protocols(&self) -> &[Protocol] {
        match self.edits_folder() {
            true => &[Protocol::Ssh, Protocol::Telnet, Protocol::Serial],
            false => self.values.protocols(),
        }
    }

    fn protocol(&self) -> Protocol {
        self.values.shown().protocol.unwrap_or_default()
    }

    /// Chooses a value, or goes back to the folder's with one that isn't set.
    fn set(
        &mut self,
        setting: Setting,
        value: &SessionSettings,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let all = cx.global::<Saved>().sessions().clone();
        self.values.set(setting, value, &all);
        self.error = None;
        self.update_fields(window, cx);
    }

    fn reset(&mut self, setting: Setting, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(input) = self.fields.get(&setting) {
            input.update(cx, |input, cx| input.set_value("", window, cx));
        }
        let all = cx.global::<Saved>().sessions().clone();
        self.values.reset(setting, &all);
        self.error = None;
        self.update_fields(window, cx);
        if setting == Setting::LogonSteps {
            self.update_steps(window, cx);
        }
    }

    /// The text of a field has changed.
    fn typed(&mut self, setting: Setting, window: &mut Window, cx: &mut Context<Self>) {
        let text = self.fields[&setting].read(cx).value();
        // Otherwise deleting the text would also turn off sending it.
        if setting == Setting::IdleText && text.is_empty() {
            return;
        }
        // A mistake is reported when the form is accepted.
        let value = read(setting, &text).unwrap_or_default();
        self.set(setting, &value, window, cx);
    }

    #[cfg(test)]
    pub fn type_into(
        &mut self,
        setting: Setting,
        text: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let (input, text) = (self.fields[&setting].clone(), text.to_owned());
        input.update(cx, |input, cx| input.set_value(text, window, cx));
        self.typed(setting, window, cx);
    }

    #[cfg(test)]
    pub fn step_rows(&self) -> Entity<StepRows> {
        self.steps.as_ref().unwrap().0.clone()
    }

    /// Shows in the empty fields what counts instead.
    fn update_fields(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        for (setting, input) in &self.fields {
            let shown = match self.values.is_several(*setting) {
                true => "Several values".into(),
                false => match (
                    written(*setting, self.values.shown()),
                    self.source(*setting),
                ) {
                    (Some(value), Some(source)) => format!("{value}, {source}"),
                    (Some(value), None) => value,
                    (None, _) => self.usual_text(*setting).into(),
                },
            };
            input.update(cx, |input, cx| input.set_placeholder(shown, window, cx));
        }
        let address = match self.protocol() {
            Protocol::Ssh => "192.0.2.1 or user@host:port",
            Protocol::Telnet => "192.0.2.1 or host:port",
            Protocol::Serial if cfg!(windows) => "COM3",
            Protocol::Serial => "/dev/ttyUSB0",
        };
        (self.address).update(cx, |input, cx| input.set_placeholder(address, window, cx));
        cx.notify();
    }

    /// For a field that nothing has a value for.
    fn usual_text(&self, setting: Setting) -> &'static str {
        match setting {
            Setting::Port if self.values.is_several(Setting::Protocol) => "The usual one",
            Setting::Port if self.protocol() == Protocol::Telnet => "23",
            Setting::Port => "22",
            Setting::User => "Optional",
            Setting::KeyFile => "OpenSSH or PPK file",
            Setting::BaudRate => "9600",
            Setting::IdleText => "\\r",
            Setting::IdleMinutes => "5",
            _ => "",
        }
    }

    /// Where a value comes from that isn't set here.
    fn source(&self, setting: Setting) -> Option<String> {
        if !self.is_editing() {
            return None;
        }
        Some(match self.values.source(setting)? {
            Source::Folder(name) => format!("from {name}"),
            Source::Settings => "from Settings".into(),
        })
    }

    fn choose_protocol(&mut self, protocol: Protocol, window: &mut Window, cx: &mut Context<Self>) {
        if self.has_address() {
            self.address.update(cx, |input, cx| input.focus(window, cx));
            if protocol == Protocol::Serial {
                self.find_ports(cx);
            }
        }
        self.start_from_template(window, cx);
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

    /// Connects, or keeps what was edited.
    pub fn accept(&mut self, cx: &mut Context<Self>) {
        let event = match &self.edited {
            Some(edited) => {
                (self.edit_made(edited, cx)).map(|edit| QuickConnectEvent::Save(Box::new(edit)))
            }
            None => (self.opening(cx)).map(|opening| QuickConnectEvent::Connect(Box::new(opening))),
        };
        match event {
            Ok(event) => cx.emit(event),
            Err(error) => self.fail(error, cx),
        }
    }

    /// What the template and the form say together.
    fn chosen(&self, cx: &App) -> SessionSettings {
        let mut settings = match &self.quick {
            Some(quick) => quick.template.settings.clone(),
            None => SessionSettings::default(),
        };
        if self.protocol() != settings.protocol.unwrap_or_default() {
            settings.port = None;
        }
        settings.protocol = Some(self.protocol());
        let changes = self.values.changes(|setting| self.has_row(setting));
        changes.apply(&mut settings);
        if self.values.is_touched(Setting::User) && self.has_row(Setting::User) {
            let typed = settings.user.take();
            let credentials = cx.global::<Logins>().credentials();
            log_in_as(&mut settings, typed, credentials);
        }
        settings
    }

    fn opening(&self, cx: &App) -> Result<Opening, String> {
        self.check(cx)?;
        let all = cx.global::<Saved>().sessions();
        let credentials = cx.global::<Logins>().credentials();
        let address = self.address.read(cx).value();
        let opening = Opening::unsaved(self.chosen(cx), &address, all, credentials)?;
        let Some(quick) = self.quick.as_ref().filter(|quick| quick.save) else {
            return Ok(opening);
        };
        let (parts, _) = self.typed_address(cx)?;
        let name = quick.name.read(cx).value().trim().to_owned();
        let mut session = SavedSession {
            id: quick.id.clone(),
            name: match name.is_empty() {
                true => parts.host.clone(),
                false => name,
            },
            folder: quick.folder.clone(),
            address: parts.host,
            settings: opening.settings,
            ..SavedSession::default()
        };
        // The folder gives it the rest, now and later.
        all.leave_to_folder(&mut session);
        Ok(Opening {
            asks_first: true,
            ..Opening::saved(&session, all)?
        })
    }

    fn edit_made(&self, edited: &Edited, cx: &App) -> Result<Edit, String> {
        self.check(cx)?;
        let mut changes = self.values.changes(|setting| self.has_row(setting));
        let name = edited.name.read(cx).value().trim().to_owned();
        let what = match &edited.what {
            Editing::Session { session, is_new } => {
                let (parts, _) = self.typed_address(cx)?;
                let session = SavedSession {
                    name: match name.is_empty() {
                        true => parts.host.clone(),
                        false => name,
                    },
                    address: parts.host.clone(),
                    notes: edited.notes.read(cx).value().trim().into(),
                    ..(**session).clone()
                };
                for (setting, value) in from_address(parts) {
                    changes.set(setting, &value);
                }
                Editing::Session {
                    session: Box::new(session),
                    is_new: *is_new,
                }
            }
            Editing::Folder(_) if name.is_empty() => return Err("Type a name.".into()),
            Editing::Folder(folder) => Editing::Folder(Box::new(Folder {
                name,
                ..(**folder).clone()
            })),
            Editing::Template { .. } if name.is_empty() => return Err("Type a name.".into()),
            Editing::Template { template, is_new } => Editing::Template {
                template: Box::new(Template {
                    name,
                    ..(**template).clone()
                }),
                is_new: *is_new,
            },
            Editing::Sessions(ids) => Editing::Sessions(ids.clone()),
        };
        let edit = Edit {
            what,
            changes,
            folder: edited.folder.clone().filter(|_| edited.moved),
        };
        if self.values.is_touched(Setting::JumpHost) {
            let mut all = Sessions::clone(cx.global::<Saved>().sessions());
            edit.apply(&mut all);
            all.check_jump_hosts().map_err(|why| {
                let why = why.strip_prefix("the ").unwrap_or(&why);
                format!("The {why}.")
            })?;
        }
        Ok(edit)
    }

    fn typed_address(&self, cx: &App) -> Result<(AddressParts, Protocol), String> {
        let protocol = Settings::from(self.values.shown()).protocol;
        let parts = AddressParts::new(protocol, &self.address.read(cx).value())?;
        Ok((parts, self.protocol()))
    }

    /// Whether the form has a row for it now. What isn't used stays as it was.
    fn has_row(&self, setting: Setting) -> bool {
        let uses = |protocol| self.protocols().contains(&protocol);
        match setting {
            Setting::Port | Setting::JumpHost => uses(Protocol::Ssh) || uses(Protocol::Telnet),
            // The logon steps need them too.
            Setting::User | Setting::Credential => {
                let steps = self.values.shown().logon_steps.iter().flatten();
                uses(Protocol::Ssh)
                    || self.is_editing()
                    || steps
                        .into_iter()
                        .any(|step| step.send.contains(SavedStep::USER))
            }
            Setting::Key
            | Setting::KeyFile
            | Setting::FilesOnly
            | Setting::Forwards
            | Setting::OldAlgorithms => uses(Protocol::Ssh),
            Setting::LocalEcho | Setting::Enter => uses(Protocol::Telnet),
            Setting::BaudRate
            | Setting::DataBits
            | Setting::Parity
            | Setting::StopBits
            | Setting::FlowControl => uses(Protocol::Serial),
            _ => true,
        }
    }

    /// Looks for mistakes in what was typed.
    fn check(&self, cx: &App) -> Result<(), String> {
        for setting in TYPED.into_iter().filter(|setting| self.has_row(*setting)) {
            let text = self.fields[&setting].read(cx).value();
            if self.values.is_touched(setting) && !text.trim().is_empty() {
                read(setting, &text)?;
            }
        }
        if let Some((steps, _)) = &self.steps
            && self.values.is_touched_and_set(Setting::LogonSteps)
        {
            steps.read(cx).steps(cx)?;
        }
        let shown = self.values.shown();
        let own = |setting| self.values.is_own(setting) && self.has_row(setting);
        let no_text = self.fields[&Setting::IdleText].read(cx).value().is_empty();
        if no_text
            && own(Setting::IdleText)
            && shown.idle_text.as_ref().is_some_and(|t| !t.is_empty())
        {
            return Err("Type the text to send when idle.".into());
        }
        if own(Setting::Key)
            && shown.key == Some(KeyFrom::File)
            && shown.key_file.is_none()
            && !self.values.is_several(Setting::KeyFile)
        {
            return Err("Choose the key file.".into());
        }
        if let (Some(font), Some(fonts)) = (&shown.font, &self.fonts)
            && self.values.is_touched(Setting::Font)
            && font != Terminal::DEFAULT_FONT
            && !fonts.contains(font)
        {
            return Err(format!("The font \"{font}\" is not installed."));
        }
        Ok(())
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
                        let input = this.fields[&Setting::KeyFile].clone();
                        input.update(cx, |input, cx| input.set_value(path, window, cx));
                        this.typed(Setting::KeyFile, window, cx);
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
        cx.emit(QuickConnectEvent::Connect(Box::new(Opening::plain(
            shell, None,
        ))));
    }

    fn key_down(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        if event.keystroke.key == "escape" {
            cx.emit(QuickConnectEvent::Dismiss);
            cx.stop_propagation();
        }
        // A field has handled it, and it would now replace selected text.
        if event.keystroke.key == "enter" {
            if self.focus.is_focused(window) && self.is_editing() {
                self.accept(cx);
            }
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
        if self.is_editing() {
            return;
        }
        // The title bar moves the window, and its box closes this by itself.
        if event.position.y > crate::workspace::TITLE_BAR_HEIGHT {
            cx.emit(QuickConnectEvent::Dismiss);
        }
    }

    /// A row with its name, and for what is set here a mark and a way back.
    fn setting_row(
        &self,
        label: &'static str,
        setting: Setting,
        content: impl IntoElement,
        cx: &mut Context<Self>,
    ) -> Div {
        let row = row(label, cx).child(content);
        if !self.is_editing() {
            return row;
        }
        let is_typed = self.fields.get(&setting);
        let text = is_typed.map(|input| input.read(cx).value());
        let is_own = self.values.is_own(setting) || text.is_some_and(|text| !text.is_empty());
        if !is_own {
            // The fields say it themselves.
            let source = match is_typed {
                Some(_) => None,
                None if self.values.is_several(setting) => Some("Several values".into()),
                None => self.source(setting),
            };
            return row.children(source.map(|source| hint(source, cx).flex_none()));
        }
        let several = (is_typed.is_none() && self.values.is_several(setting))
            .then(|| hint("Several values", cx).flex_none());
        let accent = cx.theme().ring;
        let mark = div()
            .absolute()
            .left(px(-8.))
            .top(px(9.))
            .size(px(5.))
            .rounded_full()
            .bg(accent);
        let id = SharedString::from(format!("reset-{setting:?}"));
        let what = match self.values.is_below(setting) {
            true => "Use the folder's",
            false => "Use the default",
        };
        let reset = Button::new(id)
            .icon(Icon::new(IconName::Undo2).size(px(12.)))
            .ghost()
            .size(px(20.))
            .tab_stop(false)
            .tooltip(what)
            .accessibility_label(format!("{what}: {label}"))
            .on_click(cx.listener(move |this, _, window, cx| this.reset(setting, window, cx)));
        row.relative()
            .child(mark)
            .children(several)
            .child(div().flex_1())
            .child(reset)
    }

    /// Buttons of which one is chosen. It stands out less when it isn't set here.
    fn choice<T: Copy + PartialEq + 'static>(
        &self,
        setting: Setting,
        options: &[(&'static str, T)],
        chosen: T,
        put: fn(&mut SessionSettings, T),
        cx: &mut Context<Self>,
    ) -> Div {
        self.choice_then(setting, options, chosen, put, |_, _, _, _| {}, cx)
    }

    /// The colors to mark a session with, as their signs. The line below has the name of the chosen
    /// one.
    fn mark_rows(&self, cx: &mut Context<Self>) -> [Div; 2] {
        let marks = [Mark::None].into_iter().chain(Mark::COLORS);
        let chosen = self.values.shown().mark.unwrap_or_default();
        let buttons = self.choice_buttons(
            Setting::Mark,
            &Vec::from_iter(marks.map(|mark| match mark {
                Mark::None => (mark::label(mark), mark),
                mark => ("", mark),
            })),
            chosen,
            |settings, mark| settings.mark = Some(mark),
            |_, _, _, _| {},
            cx,
        );
        let buttons = (buttons.into_iter()).map(|(button, mark)| match mark {
            Mark::None => button,
            mark => button
                .w(px(22.))
                .px_0()
                .tooltip(mark::label(mark))
                .accessibility_label(mark::label(mark))
                .child(mark::sign(mark, px(12.))),
        });
        let choice = div().flex().flex_wrap().gap_0p5().children(buttons);
        let where_to = "in the session list, on the tab and around the terminal.";
        let about = match chosen {
            _ if self.values.is_several(Setting::Mark) => format!("Shown {where_to}"),
            Mark::None => format!("A color is shown {where_to}"),
            mark => format!("{} {where_to}", mark::label(mark)),
        };
        [
            self.setting_row("Mark", Setting::Mark, choice, cx),
            row("", cx).child(hint(about, cx)),
        ]
    }

    fn choice_then<T: Copy + PartialEq + 'static>(
        &self,
        setting: Setting,
        options: &[(&'static str, T)],
        chosen: T,
        put: fn(&mut SessionSettings, T),
        then: fn(&mut Self, T, &mut Window, &mut Context<Self>),
        cx: &mut Context<Self>,
    ) -> Div {
        let buttons = self.choice_buttons(setting, options, chosen, put, then, cx);
        let buttons = buttons.into_iter().map(|(button, _)| button);
        div().flex().flex_wrap().gap_1().children(buttons)
    }

    fn choice_buttons<T: Copy + PartialEq + 'static>(
        &self,
        setting: Setting,
        options: &[(&'static str, T)],
        chosen: T,
        put: fn(&mut SessionSettings, T),
        then: fn(&mut Self, T, &mut Window, &mut Context<Self>),
        cx: &mut Context<Self>,
    ) -> Vec<(Button, T)> {
        let several = self.values.is_several(setting);
        let quiet = self.is_editing() && !self.values.is_own(setting);
        let buttons = options.iter().enumerate().map(|(index, &(label, value))| {
            let id = SharedString::from(format!("{setting:?}-{index}"));
            let chosen = !several && value == chosen;
            let button = choice_button(id, label, chosen, cx)
                .when(chosen && quiet, |button| {
                    let theme = cx.theme();
                    button
                        .bg(theme.button)
                        .border_color(theme.muted_foreground.opacity(0.6))
                })
                .on_click(cx.listener(move |this, _, window, cx| {
                    let mut settings = SessionSettings::default();
                    put(&mut settings, value);
                    this.set(setting, &settings, window, cx);
                    then(this, value, window, cx);
                }));
            (button, value)
        });
        buttons.collect()
    }

    fn field(&self, setting: Setting, label: &'static str) -> Input {
        small_input(&self.fields[&setting], label)
    }

    /// A row with one typed value.
    fn typed_row(
        &self,
        label: &'static str,
        setting: Setting,
        width: Option<f32>,
        cx: &mut Context<Self>,
    ) -> Div {
        let field = self.field(setting, label);
        // With room for where the value comes from.
        let extra = if self.is_editing() { 110. } else { 0. };
        let field = field.when_some(width, |field, width| field.w(px(width + extra)));
        self.setting_row(label, setting, field, cx)
    }

    fn protocol_row(&self, cx: &mut Context<Self>) -> Div {
        let options = [
            ("SSH", Protocol::Ssh),
            ("Telnet", Protocol::Telnet),
            ("Serial", Protocol::Serial),
        ];
        let choice = self.choice_then(
            Setting::Protocol,
            &options,
            self.protocol(),
            |settings, protocol| settings.protocol = Some(protocol),
            Self::choose_protocol,
            cx,
        );
        self.setting_row("Protocol", Setting::Protocol, choice, cx)
    }

    fn ssh_rows(&self, cx: &mut Context<Self>) -> Vec<Div> {
        let shown = self.values.shown();
        let keys = [
            ("From agent", KeyFrom::Agent),
            ("File", KeyFrom::File),
            ("None", KeyFrom::None),
        ];
        let key = shown.key.unwrap_or_default();
        let keys = self.choice_then(
            Setting::Key,
            &keys,
            key,
            |settings, key| settings.key = Some(key),
            |this, key, window, cx| {
                if key == KeyFrom::File {
                    let input = this.fields[&Setting::KeyFile].clone();
                    input.update(cx, |input, cx| input.focus(window, cx));
                }
            },
            cx,
        );
        let key_detail = match key {
            _ if self.values.is_several(Setting::Key) => None,
            KeyFrom::File => {
                let browse = small_button("browse", "Browse")
                    .on_click(cx.listener(|this, _, window, cx| this.browse_for_key(window, cx)));
                let field = div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .gap_2()
                    .child(self.field(Setting::KeyFile, "Key file"))
                    .child(browse);
                Some(self.setting_row("", Setting::KeyFile, field, cx))
            }
            KeyFrom::Agent => Some(row("", cx).child(hint(
                if cfg!(windows) {
                    "Tries the keys in Pageant and the Windows OpenSSH agent, then asks for a \
                     password."
                } else {
                    "Tries the keys in your SSH agent, then asks for a password."
                },
                cx,
            ))),
            KeyFrom::None => Some(row("", cx).child(hint(
                "For devices that only take a password, or that hang up after a few wrong keys.",
                cx,
            ))),
        };
        let opens = self.choice(
            Setting::FilesOnly,
            &[("Terminal", false), ("Files only", true)],
            shown.files_only.unwrap_or_default(),
            |settings, files_only| settings.files_only = Some(files_only),
            cx,
        );
        let old = self.choice(
            Setting::OldAlgorithms,
            &[("Off", false), ("Allow", true)],
            shown.old_algorithms.unwrap_or_default(),
            |settings, old| settings.old_algorithms = Some(old),
            cx,
        );
        let about_user = match self.credential(cx).and_then(|credential| credential.user) {
            Some(user) => Some(format!("The credential logs in as \"{user}\" instead.")),
            // Otherwise the folder's is used.
            None if self.values.is_below(Setting::User) => None,
            None => Some("If empty, you are asked. Some devices accept any name.".into()),
        };
        let credentials = self.credentials(cx).into_any_element();
        let mut rows = vec![self.typed_row("User name", Setting::User, None, cx)];
        rows.extend(about_user.map(|about| row("", cx).child(hint(about, cx))));
        rows.extend([
            self.setting_row("Credential", Setting::Credential, credentials, cx),
            self.setting_row("Key", Setting::Key, keys, cx),
        ]);
        rows.extend(key_detail);
        rows.push(self.setting_row("Opens", Setting::FilesOnly, opens, cx));
        rows.push(self.setting_row("Old algorithms", Setting::OldAlgorithms, old, cx));
        rows
    }

    fn credential(&self, cx: &App) -> Option<Credential> {
        let id = self.values.shown().credential.as_deref()?;
        cx.global::<Logins>().credentials().get(id).cloned()
    }

    /// A menu with the saved credentials.
    fn credentials(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let chosen = self.values.shown().credential.as_deref();
        let label = match (chosen, self.credential(cx)) {
            _ if self.values.is_several(Setting::Credential) => "Several values".into(),
            (None | Some(""), _) => "None".into(),
            (Some(_), Some(credential)) => credential.name,
            (Some(_), None) => "Deleted".into(),
        };
        // Where a folder has one, having none is a choice too.
        let none = (self.none_is_a_choice(Setting::Credential)).then(String::new);
        let this = cx.weak_entity();
        let choose = move |credential: Option<String>, window: &mut Window, cx: &mut App| {
            let chosen = SessionSettings {
                credential,
                ..SessionSettings::default()
            };
            // This fails when the form has closed.
            let _ = this.update(cx, |this, cx| {
                this.set(Setting::Credential, &chosen, window, cx);
            });
        };
        credential_menu("credential", label, vec![("None", none)], choose)
    }

    /// A menu with the sets of buttons and keys.
    fn button_sets(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let all = library::get(cx);
        let label = match self.values.shown().button_set.as_deref() {
            _ if self.values.is_several(Setting::ButtonSet) => "Several values".into(),
            None | Some("") => "The default one".into(),
            Some(id) => match all.set(id) {
                Some(set) => set.name.clone(),
                None => "Deleted".into(),
            },
        };
        let first = (self.none_is_a_choice(Setting::ButtonSet)).then(String::new);
        let this = cx.weak_entity();
        Button::new("button-set")
            .label(label)
            .dropdown_caret(true)
            .xsmall()
            .h(px(22.))
            .px_2()
            .dropdown_menu(move |menu, _, cx| {
                let item = |label: String, button_set: Option<String>| {
                    let chosen = SessionSettings {
                        button_set,
                        ..SessionSettings::default()
                    };
                    let this = this.clone();
                    PopupMenuItem::new(label).on_click(move |_, window, cx| {
                        // This fails when the form has closed.
                        let _ = this.update(cx, |this, cx| {
                            this.set(Setting::ButtonSet, &chosen, window, cx);
                        });
                    })
                };
                let menu = menu.scrollable(true).max_h(px(320.));
                let menu = menu.item(item("The default one".into(), first.clone()));
                (library::get(cx).sets.iter()).fold(menu, |menu, set| {
                    menu.item(item(set.name.clone(), Some(set.id.clone())))
                })
            })
    }

    /// The saved session to go through, and a box to find another one.
    fn jump_host_row(&self, cx: &mut Context<Self>) -> Div {
        if let Some((picker, _)) = &self.picking {
            let label = row("Jump host", cx).items_start();
            return label.child(picker.clone());
        }
        let all = cx.global::<Saved>().sessions();
        // A folder's jump host can be in the folder itself.
        let itself = match self.edited.as_ref().map(|edited| &edited.what) {
            Some(Editing::Session { session, .. }) => Some(&*session.id),
            _ => None,
        };
        let chosen = self.values.shown().jump_host.as_deref();
        let label = match chosen.filter(|id| !id.is_empty() && Some(*id) != itself) {
            _ if self.values.is_several(Setting::JumpHost) => "Several values".into(),
            None => "None".into(),
            Some(id) => (all.session(id)).map_or("Deleted".into(), |session| session.name.clone()),
        };
        let button = small_button("jump-host", label)
            .dropdown_caret(true)
            .on_click(cx.listener(|this, _, window, cx| this.pick_jump_host(window, cx)));
        self.setting_row("Jump host", Setting::JumpHost, button, cx)
    }

    pub fn pick_jump_host(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let all = cx.global::<Saved>().sessions().clone();
        let edited = match self.edited.as_ref().map(|edited| &edited.what) {
            Some(Editing::Session { session, .. }) => [session.id.clone()].into(),
            Some(Editing::Sessions(ids)) => ids.iter().cloned().collect(),
            _ => HashSet::new(),
        };
        let picker = cx.new(|cx| JumpPicker::new(all, edited, window, cx));
        let events = cx.subscribe_in(&picker, window, |this, _, event, window, cx| {
            this.picking = None;
            this.focus.focus(window, cx);
            if let JumpPickerEvent::Chosen(id) = event {
                // Where a folder has one, having none is a choice too.
                let none = || this.none_is_a_choice(Setting::JumpHost).then(String::new);
                let chosen = SessionSettings {
                    jump_host: id.clone().or_else(none),
                    ..SessionSettings::default()
                };
                this.set(Setting::JumpHost, &chosen, window, cx);
            }
            cx.notify();
        });
        self.picking = Some((picker, events));
        cx.notify();
    }

    /// Otherwise choosing none only takes the setting away.
    fn none_is_a_choice(&self, setting: Setting) -> bool {
        let edited = self.edited.as_ref();
        self.values.is_below(setting)
            || edited.is_some_and(|edited| matches!(edited.what, Editing::Sessions(_)))
    }

    /// The logon steps, and the login that they use.
    fn logon_rows(&self, cx: &mut Context<Self>) -> Vec<Div> {
        let mut rows = vec![];
        // SSH logs in with these itself, so they are on the other page there.
        if !self.protocols().contains(&Protocol::Ssh) {
            rows.push(self.typed_row("User name", Setting::User, None, cx));
            let credentials = self.credentials(cx).into_any_element();
            rows.push(self.setting_row("Credential", Setting::Credential, credentials, cx));
        }
        let about = "They run after connecting. Typing stops them.";
        let about = hint(about, cx);
        rows.push(self.setting_row("Steps", Setting::LogonSteps, about, cx));
        rows.extend((self.steps.as_ref()).map(|(steps, _)| div().child(steps.clone())));
        rows.push(div().child(hint(
            "{user} and {password} come from the credential, and are asked for without one. \\r is \
             the Enter key. Waiting for {prompt} means any command prompt. {reply} is the answer \
             to a TL1 command that was sent with {tag}.",
            cx,
        )));
        rows
    }

    fn telnet_rows(&self, cx: &mut Context<Self>) -> Vec<Div> {
        let shown = self.values.shown();
        let echo = self.choice(
            Setting::LocalEcho,
            &[
                ("Automatic", Echo::Auto),
                ("On", Echo::On),
                ("Off", Echo::Off),
            ],
            shown.local_echo.unwrap_or_default(),
            |settings, echo| settings.local_echo = Some(echo),
            cx,
        );
        let enter = self.choice(
            Setting::Enter,
            &[("CR", EnterKey::Cr), ("CR LF", EnterKey::Crlf)],
            shown.enter.unwrap_or_default(),
            |settings, enter| settings.enter = Some(enter),
            cx,
        );
        vec![
            self.setting_row("Local echo", Setting::LocalEcho, echo, cx),
            row("", cx).child(hint("Turn it on if you can't see what you type.", cx)),
            self.setting_row("Enter sends", Setting::Enter, enter, cx),
        ]
    }

    fn serial_rows(&self, cx: &mut Context<Self>) -> Vec<Div> {
        let shown = self.values.shown();
        let data_bits = self.choice(
            Setting::DataBits,
            &[("5", 5), ("6", 6), ("7", 7), ("8", 8)],
            shown.data_bits.unwrap_or(8),
            |settings, bits| settings.data_bits = Some(bits),
            cx,
        );
        let parity = self.choice(
            Setting::Parity,
            &[
                ("None", ParityBit::None),
                ("Even", ParityBit::Even),
                ("Odd", ParityBit::Odd),
            ],
            shown.parity.unwrap_or_default(),
            |settings, parity| settings.parity = Some(parity),
            cx,
        );
        let stop_bits = self.choice(
            Setting::StopBits,
            &[("1", 1), ("2", 2)],
            shown.stop_bits.unwrap_or(1),
            |settings, bits| settings.stop_bits = Some(bits),
            cx,
        );
        let flow_control = self.choice(
            Setting::FlowControl,
            &[
                ("None", Flow::None),
                ("Hardware", Flow::Hardware),
                ("Software", Flow::Software),
            ],
            shown.flow_control.unwrap_or_default(),
            |settings, flow| settings.flow_control = Some(flow),
            cx,
        );
        let found = (self.has_address()).then(|| row("", cx).child(self.found_ports(cx)));
        let mut rows = Vec::from_iter(found);
        rows.extend([
            self.typed_row("Speed", Setting::BaudRate, Some(80.), cx),
            self.setting_row("Data bits", Setting::DataBits, data_bits, cx),
            self.setting_row("Parity", Setting::Parity, parity, cx),
            self.setting_row("Stop bits", Setting::StopBits, stop_bits, cx),
            self.setting_row("Flow control", Setting::FlowControl, flow_control, cx),
        ]);
        rows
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
        let text = self.values.shown().idle_text.as_deref();
        let sends = text.is_some_and(|text| !text.is_empty());
        let choice = self.choice_then(
            Setting::IdleText,
            &[("Do nothing", false), ("Send text", true)],
            sends,
            |settings, send| {
                let text = if send { "\r" } else { "" };
                settings.idle_text = Some(text.into());
            },
            |this, send, window, cx| {
                let text = if send { "\\r" } else { "" };
                let input = this.fields[&Setting::IdleText].clone();
                input.update(cx, |input, cx| input.set_value(text, window, cx));
            },
            cx,
        );
        let mut choice = self.setting_row("When idle", Setting::IdleText, choice, cx);
        if self.values.is_several(Setting::IdleText) {
            choice = choice.child(hint("Several values", cx));
        }
        if !sends {
            return vec![choice];
        }
        vec![
            choice,
            self.typed_row("Text to send", Setting::IdleText, Some(90.), cx),
            self.typed_row("After minutes", Setting::IdleMinutes, Some(50.), cx),
            row("", cx).child(hint(
                "For devices that log out idle users. \\r is Enter. It can land in a command \
                 you have half typed.",
                cx,
            )),
        ]
    }

    fn reconnect_row(&self, cx: &mut Context<Self>) -> Div {
        let choice = self.choice(
            Setting::AutoReconnect,
            &[("Wait for me", false), ("Connect again", true)],
            self.values.shown().auto_reconnect.unwrap_or_default(),
            |settings, again| settings.auto_reconnect = Some(again),
            cx,
        );
        self.setting_row("If lost", Setting::AutoReconnect, choice, cx)
    }

    /// How the terminal looks and works.
    fn terminal_rows(&self, cx: &mut Context<Self>) -> Vec<Div> {
        let shown = self.values.shown();
        let backspace = self.choice(
            Setting::Backspace,
            &[("Delete", Backspace::Delete), ("Ctrl+H", Backspace::CtrlH)],
            shown.backspace.unwrap_or_default(),
            |settings, backspace| settings.backspace = Some(backspace),
            cx,
        );
        let log = self.choice(
            Setting::LogEveryConnection,
            &[("When I start one", false), ("Every connection", true)],
            shown.log_every_connection.unwrap_or_default(),
            |settings, every| settings.log_every_connection = Some(every),
            cx,
        );
        let color = |label, setting, cx: &mut Context<Self>| {
            let color = color_of(setting, shown).filter(|_| !self.values.is_several(setting));
            let swatch = div()
                .flex_none()
                .size(px(16.))
                .rounded(px(2.))
                .border_1()
                .border_color(cx.theme().window_border)
                .when_some(color, |swatch, color| {
                    swatch.bg(gpui::rgb(u32::from_be_bytes([
                        0, color.r, color.g, color.b,
                    ])))
                });
            let field = div()
                .flex()
                .items_center()
                .gap_2()
                .child(swatch)
                .child(self.field(setting, label).w(px(190.)));
            self.setting_row(label, setting, field, cx)
        };
        let button_set = self.button_sets(cx).into_any_element();
        let mut rows = Vec::from(self.mark_rows(cx));
        rows.extend([
            self.typed_row("Font", Setting::Font, None, cx),
            self.typed_row("Text size", Setting::FontSize, Some(80.), cx),
            color("Background", Setting::Background, cx),
            color("Text color", Setting::Text, cx),
            color("Cursor", Setting::Cursor, cx),
            self.setting_row("Button set", Setting::ButtonSet, button_set, cx),
            self.setting_row("Backspace", Setting::Backspace, backspace, cx),
            self.typed_row("Paste delay", Setting::PasteCharacterDelay, Some(80.), cx),
            row("", cx).child(hint("Milliseconds after each character.", cx)),
            self.typed_row("", Setting::PasteLineDelay, Some(80.), cx),
            row("", cx).child(hint("Milliseconds after each line.", cx)),
            self.setting_row("Session log", Setting::LogEveryConnection, log, cx),
            self.typed_row("Terminal name", Setting::TerminalName, None, cx),
            row("", cx).child(hint(
                "What SSH and Telnet devices are told, from the next connection on.",
                cx,
            )),
        ]);
        rows
    }

    /// Everything about the connection, for each protocol that is in use.
    fn connection_rows(&self, cx: &mut Context<Self>) -> Vec<Div> {
        let protocols = self.protocols().to_vec();
        let mut rows = vec![];
        if self.has_row(Setting::Port) {
            rows.push(self.typed_row("Port", Setting::Port, Some(80.), cx));
        }
        if self.edits_folder() && self.has_row(Setting::Port) {
            let name = match self.protocol() {
                Protocol::Ssh => "SSH",
                Protocol::Telnet => "Telnet",
                Protocol::Serial => "serial",
            };
            let about = format!("Only for sessions in it that use {name} too.");
            rows.push(row("", cx).child(hint(about, cx)));
        }
        if self.has_row(Setting::JumpHost) {
            rows.push(self.jump_host_row(cx));
        }
        for protocol in &protocols {
            if protocols.len() > 1 {
                let name = match protocol {
                    Protocol::Ssh => "SSH",
                    Protocol::Telnet => "Telnet",
                    Protocol::Serial => "Serial",
                };
                rows.push(
                    div()
                        .pt_2()
                        .border_t_1()
                        .border_color(cx.theme().window_border)
                        .font_weight(FontWeight::SEMIBOLD)
                        .child(name),
                );
            }
            rows.extend(match protocol {
                Protocol::Ssh => self.ssh_rows(cx),
                Protocol::Telnet => self.telnet_rows(cx),
                Protocol::Serial => self.serial_rows(cx),
            });
        }
        if protocols.len() > 1 {
            let line = cx.theme().window_border;
            rows.push(div().border_t_1().border_color(line));
        }
        rows.extend(self.idle_rows(cx));
        rows
    }

    /// The title, and the pages of settings.
    fn heading(&self, edited: &Edited, cx: &mut Context<Self>) -> Div {
        let all = cx.global::<Saved>().sessions();
        let title = match &edited.what {
            Editing::Session { is_new: true, .. } => "New session".into(),
            Editing::Session { .. } => "Edit session".into(),
            Editing::Folder(folder) => match all.count_in(&folder.id) {
                0 => "Edit folder".into(),
                1 => "Edit folder with 1 session".into(),
                count => format!("Edit folder with {count} sessions"),
            },
            Editing::Template { is_new: true, .. } => "New template".into(),
            Editing::Template { .. } => "Edit template".into(),
            Editing::Sessions(ids) => format!("Edit {} sessions", ids.len()),
        };
        let pages = [
            ("Connection", Page::Connection),
            ("Logon", Page::Logon),
            ("Terminal", Page::Terminal),
        ];
        let pages = pages.map(|(label, page)| {
            choice_button(label, label, page == edited.page, cx).on_click(cx.listener(
                move |this, _, window, cx| {
                    if let Some(edited) = &mut this.edited {
                        edited.page = page;
                        // The field with the keyboard may be gone.
                        this.focus.focus(window, cx);
                        cx.notify();
                    }
                },
            ))
        });
        div()
            .flex()
            .items_center()
            .justify_between()
            .child(div().font_weight(FontWeight::SEMIBOLD).child(title))
            .child(div().flex().gap_1().children(pages))
    }

    /// `chosen` is `None` while several sessions are in different ones.
    fn folder_menu(&self, chosen: Option<&Option<String>>, cx: &mut Context<Self>) -> Div {
        let sessions = cx.global::<Saved>().sessions().clone();
        let chosen = match chosen {
            None => "Several values".into(),
            Some(None) => "None".into(),
            Some(Some(folder)) => sessions.path(folder).join(" / "),
        };
        let itself = match self.edited.as_ref().map(|edited| &edited.what) {
            Some(Editing::Folder(folder)) => Some(folder.id.clone()),
            _ => None,
        };
        let this = cx.weak_entity();
        let folder = Button::new("folder")
            .label(chosen)
            .dropdown_caret(true)
            .xsmall()
            .h(px(22.))
            .px_2()
            .dropdown_menu(move |menu, _, cx| {
                let sessions = cx.global::<Saved>().sessions().clone();
                let mut folders = folder_paths(&sessions);
                // A folder can't go into itself.
                if let Some(itself) = &itself {
                    folders.retain(|(_, id)| !sessions.is_inside(id, itself));
                }
                let item = |label: String, folder: Option<String>| {
                    let this = this.clone();
                    PopupMenuItem::new(label).on_click(move |_, window, cx| {
                        // This fails when the form has closed.
                        let _ = this.update(cx, |this, cx| {
                            this.move_to(folder.clone(), window, cx);
                        });
                    })
                };
                let menu = menu.scrollable(true).max_h(px(320.));
                (folders.into_iter()).fold(menu.item(item("None".into(), None)), |menu, folder| {
                    menu.item(item(folder.0, Some(folder.1)))
                })
            });
        row("Folder", cx).child(folder)
    }

    pub fn move_to(&mut self, folder: Option<String>, window: &mut Window, cx: &mut Context<Self>) {
        let all: Arc<Sessions> = cx.global::<Saved>().sessions().clone();
        self.values.move_to(folder.as_deref(), &all);
        if let Some(edited) = &mut self.edited {
            edited.folder = Some(folder);
            edited.moved = true;
        } else if let Some(quick) = &mut self.quick {
            quick.folder = folder;
        }
        self.update_fields(window, cx);
        self.update_steps(window, cx);
    }

    #[cfg(test)]
    pub fn error(&self) -> Option<SharedString> {
        self.error.clone()
    }

    #[cfg(test)]
    pub fn pick_template(&self, window: &mut Window, cx: &mut Context<Self>) {
        let picker = self.quick.as_ref().unwrap().picker.clone();
        picker.update(cx, |picker, cx| picker.focus(window, cx));
    }

    fn saves(&self) -> bool {
        self.quick.as_ref().is_some_and(|quick| quick.save)
    }

    /// The saved logins and the other steps that the template brings along.
    fn about_template(&self, cx: &App) -> Option<String> {
        let all = cx.global::<Saved>().sessions();
        let credentials = cx.global::<Logins>().credentials();
        let quick = self.quick.as_ref()?;
        let mut settings = self.chosen(cx);
        if quick.save {
            let around = all.inherited(quick.folder.as_deref(), settings.protocol);
            settings = around.settings.with(&settings);
        }
        let filled = |id: &Option<String>| id.clone().filter(|id| !id.is_empty());
        let steps = settings.logon_steps.as_deref().unwrap_or_default();
        let needs_login = |step: &&SavedStep| {
            step.credential.is_none()
                && (step.send.contains(SavedStep::USER) || step.send.contains(SavedStep::PASSWORD))
        };
        let uses = self.protocol() == Protocol::Ssh || steps.iter().any(|step| needs_login(&step));
        let mut logins: Vec<String> = vec![];
        let of_steps = steps.iter().map(|step| filled(&step.credential));
        for id in [filled(&settings.credential).filter(|_| uses)]
            .into_iter()
            .chain(of_steps)
            .flatten()
        {
            let name = match credentials.get(&id) {
                Some(credential) => format!("\"{}\"", credential.name),
                None => "one that was deleted".into(),
            };
            if !logins.contains(&name) {
                logins.push(name);
            }
        }
        let mut about = vec![];
        if !logins.is_empty() {
            let what = if logins.len() == 1 { "login" } else { "logins" };
            about.push(format!("Uses the saved {what} {}.", logins.join(" and ")));
        } else if let Some(Credential { name, .. }) =
            (quick.template.settings.credential.as_deref()).and_then(|id| credentials.get(id))
            && uses
        {
            about.push(format!("The saved login \"{name}\" is for another user."));
        }
        if let Some(id) = filled(&settings.jump_host)
            && self.protocol() != Protocol::Serial
        {
            let jump_host = all.session(&id);
            let name = jump_host.map_or("a deleted session", |session| &session.name);
            about.push(format!("Connects through {name}."));
        }
        match steps.len() {
            0 => {}
            1 => about.push("Then runs 1 logon step.".into()),
            count => about.push(format!("Then runs {count} logon steps.")),
        }
        (!about.is_empty()).then(|| about.join(" "))
    }

    /// What differs between devices that use the same template.
    fn basic_rows(&self, cx: &mut Context<Self>) -> Vec<Div> {
        let mut rows = vec![self.protocol_row(cx)];
        if self.has_row(Setting::Port) {
            rows.push(self.typed_row("Port", Setting::Port, Some(80.), cx));
        }
        if self.has_row(Setting::User) {
            rows.push(self.typed_row("User name", Setting::User, None, cx));
        }
        if self.protocol() == Protocol::Serial {
            rows.extend(self.serial_rows(cx));
        }
        rows
    }

    fn save_rows(&self, quick: &Quick, cx: &mut Context<Self>) -> Vec<Div> {
        let save = Checkbox::new("save-session")
            .label("Save session")
            .checked(quick.save)
            .xsmall()
            .text_size(TEXT_SIZE)
            .on_change(cx.listener(|this, save, window, cx| this.set_save(*save, window, cx)));
        let mut rows = vec![row("", cx).child(save)];
        if quick.save {
            rows.push(row("Name", cx).child(small_input(&quick.name, "Name")));
            rows.push(self.folder_menu(Some(&quick.folder), cx));
        }
        rows
    }

    pub fn set_save(&mut self, save: bool, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(quick) = &mut self.quick {
            quick.save = save;
        }
        if !save {
            // Otherwise its settings would still show.
            self.move_to(None, window, cx);
        }
        cx.notify();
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

/// A menu with the saved credentials, and with other choices before them.
pub fn credential_menu(
    id: impl Into<ElementId>,
    label: String,
    first: Vec<(&'static str, Option<String>)>,
    choose: impl Fn(Option<String>, &mut Window, &mut App) + 'static,
) -> impl IntoElement {
    let choose = Rc::new(choose);
    Button::new(id)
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
                let choose = choose.clone();
                PopupMenuItem::new(label)
                    .on_click(move |_, window, cx| choose(credential.clone(), window, cx))
            };
            let menu = menu.scrollable(true).max_h(px(320.));
            let menu = (first.iter().cloned()).fold(menu, |menu, (label, chosen)| {
                menu.item(item(label.into(), chosen))
            });
            if all.is_empty() {
                let add = PopupMenuItem::new("Add one with the key button on the left");
                return menu.item(add.disabled(true));
            }
            all.into_iter().fold(menu, |menu, credential| {
                menu.item(item(credential.name.clone(), Some(credential.id.clone())))
            })
        })
}

/// What `settings.toml` and the theme say, for what has no value anywhere else.
fn usual(serial: bool, cx: &App) -> SessionSettings {
    let settings = cx
        .global::<Preferences>()
        .for_session(&SessionSettings::default());
    let mut usual = settings.for_sessions(serial);
    let palette = theme::appearance(&settings.terminal).palette;
    let color = |engine::Rgb { r, g, b }| Some(Color { r, g, b });
    usual.colors.background = color(palette.background);
    usual.colors.text = color(palette.foreground);
    usual.colors.cursor = color(palette.cursor);
    usual
}

/// What an address such as `user@host:port` sets.
fn from_address(parts: AddressParts) -> Vec<(Setting, SessionSettings)> {
    let user = parts.user.map(|user| SessionSettings {
        user: Some(user),
        ..SessionSettings::default()
    });
    let port = parts.port.map(|port| SessionSettings {
        port: Some(port),
        ..SessionSettings::default()
    });
    let (user, port) = (
        user.map(|user| (Setting::User, user)),
        port.map(|port| (Setting::Port, port)),
    );
    user.into_iter().chain(port).collect()
}

fn color_of(setting: Setting, settings: &SessionSettings) -> Option<Color> {
    match setting {
        Setting::Background => settings.colors.background,
        Setting::Text => settings.colors.text,
        Setting::Cursor => settings.colors.cursor,
        _ => None,
    }
}

/// How a setting looks in its field. `None` if it isn't set.
fn written(setting: Setting, settings: &SessionSettings) -> Option<String> {
    let number = |number: Option<u64>| number.map(|number| number.to_string());
    match setting {
        Setting::Port => number(settings.port.map(Into::into)),
        Setting::User => settings.user.clone(),
        Setting::KeyFile => settings.key_file.clone(),
        Setting::BaudRate => number(settings.baud_rate.map(Into::into)),
        Setting::IdleText => settings.idle_text.as_deref().map(escape),
        Setting::IdleMinutes => number(settings.idle_minutes.map(Into::into)),
        Setting::TerminalName => settings.terminal_name.clone(),
        Setting::PasteCharacterDelay => number(settings.paste_character_delay_ms),
        Setting::PasteLineDelay => number(settings.paste_line_delay_ms),
        Setting::Font => settings.font.clone(),
        Setting::FontSize => settings.font_size.map(|size| size.to_string()),
        setting => color_of(setting, settings).map(|color| color.to_string()),
    }
    .filter(|text| !text.is_empty())
}

/// The opposite of [`written`]. Nothing is set by an empty text.
fn read(setting: Setting, text: &str) -> Result<SessionSettings, String> {
    let mut settings = SessionSettings::default();
    // Spaces count in the text that is sent.
    let text = match setting {
        Setting::IdleText => text,
        _ => text.trim(),
    };
    if text.is_empty() {
        return Ok(settings);
    }
    fn number<T: std::str::FromStr + PartialOrd>(
        text: &str,
        range: RangeInclusive<T>,
        mistake: impl Into<String>,
    ) -> Result<Option<T>, String> {
        let number = text.parse().ok().filter(|number| range.contains(number));
        number.map(Some).ok_or_else(|| mistake.into())
    }
    let delay = || {
        let longest = Paste::LONGEST_DELAY_MS;
        let mistake = format!("A paste delay is a number of milliseconds from 0 to {longest}.");
        number(text, 0..=longest, mistake)
    };
    let color = || {
        Color::try_from(text.to_owned())
            .map(Some)
            .map_err(|error| error + ".")
    };
    match setting {
        Setting::Port => {
            let mistake = "The port is a number from 1 to 65535.";
            settings.port = number(text, 1..=u16::MAX, mistake)?;
        }
        Setting::User => settings.user = Some(text.into()),
        Setting::KeyFile => settings.key_file = Some(text.into()),
        Setting::BaudRate => {
            let mistake = "The speed is a number, such as 9600.";
            settings.baud_rate = number(text, 50..=u32::MAX, mistake)?;
        }
        Setting::IdleText => {
            settings.idle_text =
                Some(unescape(text).map_err(|why| format!("In the idle text, {why}"))?)
        }
        Setting::IdleMinutes => {
            let mistake = "The idle time is a number of minutes from 1 to 1440.";
            settings.idle_minutes = number(text, 1..=1440, mistake)?;
        }
        Setting::TerminalName => {
            // Telnet names have at most 40 characters.
            if text.len() > 40 || !text.bytes().all(|byte| byte.is_ascii_graphic()) {
                return Err("The terminal name is one such as xterm-256color or vt220.".into());
            }
            settings.terminal_name = Some(text.into());
        }
        Setting::PasteCharacterDelay => settings.paste_character_delay_ms = delay()?,
        Setting::PasteLineDelay => settings.paste_line_delay_ms = delay()?,
        Setting::Font => settings.font = Some(text.into()),
        Setting::FontSize => {
            let (smallest, largest) = (Terminal::SMALLEST_FONT, Terminal::LARGEST_FONT);
            let mistake = format!("The text size is a number from {smallest} to {largest}.");
            settings.font_size = number(text, smallest..=largest, mistake)?;
        }
        Setting::Background => settings.colors.background = color()?,
        Setting::Text => settings.colors.text = color()?,
        Setting::Cursor => settings.colors.cursor = color()?,
        _ => {}
    }
    Ok(settings)
}

/// The opposite of [`unescape`].
pub fn escape(text: &str) -> String {
    (text.replace('\\', "\\\\"))
        .replace('\r', "\\r")
        .replace('\n', "\\n")
        .replace('\t', "\\t")
}

/// `\r`, `\n`, `\t` and `\\` in text that the user typed. The error is the end of a sentence.
pub fn unescape(text: &str) -> Result<String, String> {
    let mut result = String::new();
    let mut chars = text.chars();
    while let Some(char) = chars.next() {
        result.push(match char {
            '\\' => match chars.next() {
                Some('r') => '\r',
                Some('n') => '\n',
                Some('t') => '\t',
                Some('\\') => '\\',
                _ => return Err("use \\r, \\n, \\t or \\\\ after a backslash.".into()),
            },
            char => char,
        });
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
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let page = self.edited.as_ref().map(|edited| edited.page);
        let address = (self.has_address() && page.is_none_or(|page| page == Page::Connection))
            .then(|| {
                let label = match self.protocol() {
                    Protocol::Serial => "Port",
                    _ => "Address",
                };
                row(label, cx).child(small_input(&self.address, label))
            });
        let accept = match self.edited.as_ref().map(|edited| &edited.what) {
            None if self.saves() => small_button("connect", "Save and connect"),
            None => small_button("connect", "Connect"),
            Some(Editing::Sessions(ids)) => {
                small_button("save", format!("Change {} sessions", ids.len()))
            }
            Some(_) => small_button("save", "Save"),
        };
        let accept = accept
            .primary()
            .on_click(cx.listener(|this, _, _, cx| this.accept(cx)));
        let other = self.is_editing().then(|| {
            small_button("cancel", "Cancel")
                .on_click(cx.listener(|_, _, _, cx| cx.emit(QuickConnectEvent::Dismiss)))
        });
        let heading = (self.edited.as_ref()).map(|edited| self.heading(edited, cx));
        let mut rows: Vec<Div> = vec![];
        if let Some(edited) = self.edited.as_ref().filter(|e| e.page == Page::Connection) {
            if !matches!(edited.what, Editing::Sessions(_)) {
                rows.push(row("Name", cx).child(small_input(&edited.name, "Name")));
            }
            if !matches!(edited.what, Editing::Template { .. }) {
                rows.push(self.folder_menu(edited.folder.as_ref(), cx));
            }
        }
        if let Some(quick) = &self.quick {
            rows.push((row("Template", cx).items_start()).child(quick.picker.clone()));
            rows.extend((self.about_template(cx)).map(|about| row("", cx).child(hint(about, cx))));
        }
        rows.extend(address);
        if let Some(quick) = &self.quick {
            rows.extend(self.basic_rows(cx));
            rows.extend(self.save_rows(quick, cx));
        } else if page == Some(Page::Terminal) {
            rows.extend(self.terminal_rows(cx));
        } else if page == Some(Page::Logon) {
            rows.extend(self.logon_rows(cx));
        } else {
            rows.push(self.protocol_row(cx));
            rows.extend(self.connection_rows(cx));
            rows.push(self.reconnect_row(cx));
            let edited = self.edited.as_ref().filter(|_| self.has_address());
            rows.extend(edited.map(|edited| {
                let notes = Textarea::new(&edited.notes)
                    .h(px(64.))
                    .text_size(TEXT_SIZE)
                    .aria_label("Notes");
                row("Notes", cx).items_start().child(notes)
            }));
        }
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
        // The title and the buttons stay in view.
        let room = window.viewport_size().height - crate::workspace::TITLE_BAR_HEIGHT - px(112.);
        let rows = div()
            .id(("rows", page.map_or(0, |page| page as usize)))
            // Room for the marks.
            .ml(px(-12.))
            .pl(px(12.))
            .max_h(room.max(px(80.)))
            .overflow_y_scroll()
            .flex()
            .flex_col()
            .gap_2()
            .children(rows.into_iter().map(|row| row.flex_none()));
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
            .children(heading)
            .child(rows)
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(error)
                    .children(other)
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
        for text in ["\\", r"\x"] {
            assert!(unescape(text).is_err(), "{text:?}");
        }
    }
}
