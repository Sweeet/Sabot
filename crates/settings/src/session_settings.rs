//! What can be set for one session, or for all sessions in a folder.

use serde::{Deserialize, Deserializer, Serialize, Serializer, de};

use crate::{Backspace, Colors, SavedForward, SavedStep, Settings};

/// How a session connects, and how its terminal looks and works. What isn't set comes from the
/// folder, then from the folders above it, then from `settings.toml` or the default.
///
/// To add one, add it to [`Setting`] too. The compiler and a test point out the rest.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct SessionSettings {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub protocol: Option<Protocol>,
    #[serde(
        skip_serializing_if = "Option::is_none",
        deserialize_with = "port_number"
    )]
    pub port: Option<u16>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub user: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub key: Option<KeyFrom>,
    /// For [`KeyFrom::File`].
    #[serde(skip_serializing_if = "Option::is_none")]
    pub key_file: Option<String>,
    /// Open the device's files over SSH instead of a terminal.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub files_only: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub old_algorithms: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub local_echo: Option<Echo>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub enter: Option<EnterKey>,
    #[serde(skip_serializing_if = "Option::is_none", deserialize_with = "speed")]
    pub baud_rate: Option<u32>,
    #[serde(
        skip_serializing_if = "Option::is_none",
        deserialize_with = "data_bits"
    )]
    pub data_bits: Option<u8>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub parity: Option<ParityBit>,
    #[serde(
        skip_serializing_if = "Option::is_none",
        deserialize_with = "stop_bits"
    )]
    pub stop_bits: Option<u8>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub flow_control: Option<Flow>,
    /// Sent when nothing was typed for a while. Without it, nothing is sent.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub idle_text: Option<String>,
    #[serde(
        skip_serializing_if = "Option::is_none",
        deserialize_with = "idle_minutes"
    )]
    pub idle_minutes: Option<u32>,
    /// What SSH and Telnet devices are told.
    #[serde(
        skip_serializing_if = "Option::is_none",
        deserialize_with = "terminal_name"
    )]
    pub terminal_name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub backspace: Option<Backspace>,
    #[serde(skip_serializing_if = "Option::is_none", deserialize_with = "delay")]
    pub paste_character_delay_ms: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none", deserialize_with = "delay")]
    pub paste_line_delay_ms: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub log_every_connection: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub font: Option<String>,
    #[serde(
        skip_serializing_if = "Option::is_none",
        deserialize_with = "font_size",
        serialize_with = "short_number"
    )]
    pub font_size: Option<f32>,
    /// The ID of a saved credential. Empty for none, where a folder has one.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub credential: Option<String>,
    /// The ID of a saved SSH session that SSH and Telnet connections go through. Empty for none,
    /// where a folder has one.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub jump_host: Option<String>,
    /// What to wait for and send once the device is ready. An empty list for none, where a folder
    /// has some.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub logon_steps: Option<Vec<SavedStep>>,
    /// Ports that are forwarded whenever the session connects over SSH.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub forwards: Option<Vec<SavedForward>>,
    /// Connect again after the connection is lost.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub auto_reconnect: Option<bool>,
    /// Sets it apart from other sessions, for example because it is in production.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub mark: Option<Mark>,
    /// The ID of the button set for its terminal.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub button_set: Option<String>,
    /// Each color by itself can come from somewhere else.
    #[serde(skip_serializing_if = "Colors::is_empty")]
    pub colors: Colors,
}

/// Names one of the [`SessionSettings`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Setting {
    Protocol,
    Port,
    User,
    Key,
    KeyFile,
    FilesOnly,
    OldAlgorithms,
    LocalEcho,
    Enter,
    BaudRate,
    DataBits,
    Parity,
    StopBits,
    FlowControl,
    IdleText,
    IdleMinutes,
    TerminalName,
    Backspace,
    PasteCharacterDelay,
    PasteLineDelay,
    LogEveryConnection,
    Font,
    FontSize,
    Credential,
    JumpHost,
    LogonSteps,
    Forwards,
    AutoReconnect,
    Mark,
    ButtonSet,
    Background,
    Text,
    Cursor,
    /// One of [`Colors::named`].
    Named(usize),
}

impl Setting {
    const MOST: [Self; 33] = [
        Self::Protocol,
        Self::Port,
        Self::User,
        Self::Key,
        Self::KeyFile,
        Self::FilesOnly,
        Self::OldAlgorithms,
        Self::LocalEcho,
        Self::Enter,
        Self::BaudRate,
        Self::DataBits,
        Self::Parity,
        Self::StopBits,
        Self::FlowControl,
        Self::IdleText,
        Self::IdleMinutes,
        Self::TerminalName,
        Self::Backspace,
        Self::PasteCharacterDelay,
        Self::PasteLineDelay,
        Self::LogEveryConnection,
        Self::Font,
        Self::FontSize,
        Self::Credential,
        Self::JumpHost,
        Self::LogonSteps,
        Self::Forwards,
        Self::AutoReconnect,
        Self::Mark,
        Self::ButtonSet,
        Self::Background,
        Self::Text,
        Self::Cursor,
    ];

    pub fn all() -> impl Iterator<Item = Self> {
        let named = 0..Colors::default().named().len();
        Self::MOST.into_iter().chain(named.map(Self::Named))
    }
}

/// Runs `$do` with the field that belongs to a setting, or `$named` with the number of a color.
macro_rules! with_field {
    ($setting:expr, $do:ident, $named:expr) => {
        match $setting {
            Setting::Protocol => $do!(protocol),
            Setting::Port => $do!(port),
            Setting::User => $do!(user),
            Setting::Key => $do!(key),
            Setting::KeyFile => $do!(key_file),
            Setting::FilesOnly => $do!(files_only),
            Setting::OldAlgorithms => $do!(old_algorithms),
            Setting::LocalEcho => $do!(local_echo),
            Setting::Enter => $do!(enter),
            Setting::BaudRate => $do!(baud_rate),
            Setting::DataBits => $do!(data_bits),
            Setting::Parity => $do!(parity),
            Setting::StopBits => $do!(stop_bits),
            Setting::FlowControl => $do!(flow_control),
            Setting::IdleText => $do!(idle_text),
            Setting::IdleMinutes => $do!(idle_minutes),
            Setting::TerminalName => $do!(terminal_name),
            Setting::Backspace => $do!(backspace),
            Setting::PasteCharacterDelay => $do!(paste_character_delay_ms),
            Setting::PasteLineDelay => $do!(paste_line_delay_ms),
            Setting::LogEveryConnection => $do!(log_every_connection),
            Setting::Font => $do!(font),
            Setting::FontSize => $do!(font_size),
            Setting::Credential => $do!(credential),
            Setting::JumpHost => $do!(jump_host),
            Setting::LogonSteps => $do!(logon_steps),
            Setting::Forwards => $do!(forwards),
            Setting::AutoReconnect => $do!(auto_reconnect),
            Setting::Mark => $do!(mark),
            Setting::ButtonSet => $do!(button_set),
            Setting::Background => $do!(colors.background),
            Setting::Text => $do!(colors.text),
            Setting::Cursor => $do!(colors.cursor),
            Setting::Named(index) => $named(index),
        }
    };
}

impl SessionSettings {
    /// Makes one setting the same as in `other`, also if it isn't set there.
    pub fn take(&mut self, setting: Setting, other: &Self) {
        macro_rules! take {
            ($($field:ident).+) => { self.$($field).+.clone_from(&other.$($field).+) };
        }
        with_field!(setting, take, |index: usize| {
            *self.colors.named_mut()[index] = other.colors.named()[index];
        })
    }

    pub fn has(&self, setting: Setting) -> bool {
        macro_rules! has {
            ($($field:ident).+) => { self.$($field).+.is_some() };
        }
        with_field!(setting, has, |index: usize| self.colors.named()[index]
            .is_some())
    }

    /// Whether both have the same value for a setting, or both have none.
    pub fn same(&self, setting: Setting, other: &Self) -> bool {
        macro_rules! same {
            ($($field:ident).+) => { self.$($field).+ == other.$($field).+ };
        }
        with_field!(setting, same, |index: usize| {
            self.colors.named()[index] == other.colors.named()[index]
        })
    }

    /// The ones that are set.
    pub fn chosen(&self) -> impl Iterator<Item = Setting> + use<'_> {
        Setting::all().filter(|setting| self.has(*setting))
    }

    /// These settings, with the ones that `other` has in their place.
    pub fn with(mut self, other: &Self) -> Self {
        for setting in other.chosen() {
            self.take(setting, other);
        }
        self
    }
}

impl Settings {
    /// What `settings.toml` has for the same things. Serial connections have their own delays there.
    pub fn for_sessions(&self, serial: bool) -> SessionSettings {
        let (terminal, paste) = (&self.terminal, &self.paste);
        let (character, line) = match serial {
            true => (paste.serial_character_delay_ms, paste.serial_line_delay_ms),
            false => (paste.character_delay_ms, paste.line_delay_ms),
        };
        SessionSettings {
            terminal_name: Some(terminal.name.clone()),
            backspace: Some(self.keys.backspace),
            paste_character_delay_ms: Some(character),
            paste_line_delay_ms: Some(line),
            log_every_connection: Some(self.log.every_connection),
            font: Some(terminal.font.clone()),
            font_size: Some(terminal.font_size),
            colors: terminal.colors.clone(),
            ..SessionSettings::default()
        }
    }

    /// The settings for one session: these, with what the session and its folders set in their place.
    pub fn with(&self, session: &SessionSettings) -> Self {
        fn put<T: Clone>(place: &mut T, value: &Option<T>) {
            if let Some(value) = value {
                *place = value.clone();
            }
        }
        let mut settings = self.clone();
        let (terminal, paste) = (&mut settings.terminal, &mut settings.paste);
        put(&mut terminal.name, &session.terminal_name);
        put(&mut terminal.font, &session.font);
        put(&mut terminal.font_size, &session.font_size);
        put(&mut settings.keys.backspace, &session.backspace);
        put(
            &mut paste.character_delay_ms,
            &session.paste_character_delay_ms,
        );
        put(
            &mut paste.serial_character_delay_ms,
            &session.paste_character_delay_ms,
        );
        put(&mut paste.line_delay_ms, &session.paste_line_delay_ms);
        put(
            &mut paste.serial_line_delay_ms,
            &session.paste_line_delay_ms,
        );
        put(
            &mut settings.log.every_connection,
            &session.log_every_connection,
        );
        let colors = SessionSettings {
            colors: std::mem::take(&mut terminal.colors),
            ..SessionSettings::default()
        };
        terminal.colors = colors.with(session).colors;
        settings
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Protocol {
    #[default]
    Ssh,
    Telnet,
    Serial,
}

/// Where the key for an SSH login comes from.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum KeyFrom {
    #[default]
    Agent,
    File,
    None,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Echo {
    #[default]
    Auto,
    On,
    Off,
}

/// What the Enter key sends.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EnterKey {
    #[default]
    Cr,
    Crlf,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ParityBit {
    #[default]
    None,
    Even,
    Odd,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Flow {
    #[default]
    None,
    Hardware,
    Software,
}

/// The color that a session is marked with. The app decides how each one looks.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Mark {
    /// Not marked, where a folder has a color.
    #[default]
    None,
    Red,
    Orange,
    Yellow,
    Green,
    Teal,
    Blue,
    Purple,
    Pink,
}

impl Mark {
    pub const COLORS: [Self; 8] = [
        Self::Red,
        Self::Orange,
        Self::Yellow,
        Self::Green,
        Self::Teal,
        Self::Blue,
        Self::Purple,
        Self::Pink,
    ];
}

fn limited<'de, D, T>(
    value: D,
    fits: impl Fn(&T) -> bool,
    what: &str,
) -> Result<Option<T>, D::Error>
where
    D: Deserializer<'de>,
    T: Deserialize<'de>,
{
    (T::deserialize(value).ok().filter(fits))
        .map(Some)
        .ok_or_else(|| de::Error::custom(what))
}

fn port_number<'de, D: Deserializer<'de>>(value: D) -> Result<Option<u16>, D::Error> {
    limited(
        value,
        |port| *port != 0,
        "port must be a number from 1 to 65535",
    )
}

fn speed<'de, D: Deserializer<'de>>(value: D) -> Result<Option<u32>, D::Error> {
    limited(
        value,
        |baud| *baud >= 50,
        "baud_rate must be a number, such as 9600",
    )
}

fn data_bits<'de, D: Deserializer<'de>>(value: D) -> Result<Option<u8>, D::Error> {
    limited(
        value,
        |bits| (5..=8).contains(bits),
        "data_bits must be 5, 6, 7 or 8",
    )
}

fn stop_bits<'de, D: Deserializer<'de>>(value: D) -> Result<Option<u8>, D::Error> {
    limited(
        value,
        |bits| (1..=2).contains(bits),
        "stop_bits must be 1 or 2",
    )
}

fn idle_minutes<'de, D: Deserializer<'de>>(value: D) -> Result<Option<u32>, D::Error> {
    let what = "idle_minutes must be a number from 1 to 1440";
    limited(value, |minutes| (1..=1440).contains(minutes), what)
}

fn terminal_name<'de, D: Deserializer<'de>>(value: D) -> Result<Option<String>, D::Error> {
    crate::terminal_name(value).map(Some)
}

fn delay<'de, D: Deserializer<'de>>(value: D) -> Result<Option<u64>, D::Error> {
    crate::delay(value).map(Some)
}

fn font_size<'de, D: Deserializer<'de>>(value: D) -> Result<Option<f32>, D::Error> {
    crate::font_size(value).map(Some)
}

/// Without this, 12.3 is written as 12.300000190734863.
fn short_number<S: Serializer>(value: &Option<f32>, serializer: S) -> Result<S::Ok, S::Error> {
    let short = value.and_then(|value| value.to_string().parse::<f64>().ok());
    short.serialize(serializer)
}
