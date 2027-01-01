//! How a logon step is written in the sessions file:
//! `{ wait_for = "Password:", send = "{password}\r" }`.

use serde::{Deserialize, Deserializer, Serialize, de};

/// Waits for something from the device, and then sends something.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct SavedStep {
    /// A text, [`SavedStep::PROMPT`] or [`SavedStep::REPLY`]. Empty for a short quiet time.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub wait_for: String,
    /// It can have [`SavedStep::USER`], [`SavedStep::PASSWORD`] and [`SavedStep::TAG`] in it.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub send: String,
    /// The ID of a saved credential, instead of the session's. Empty to ask each time.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub credential: Option<String>,
    /// How long to wait.
    #[serde(skip_serializing_if = "Option::is_none", deserialize_with = "seconds")]
    pub seconds: Option<u32>,
}

impl SavedStep {
    pub const PROMPT: &str = "{prompt}";
    /// To the TL1 command that was sent before.
    pub const REPLY: &str = "{reply}";
    pub const USER: &str = "{user}";
    pub const PASSWORD: &str = "{password}";
    /// A new one for each TL1 command.
    pub const TAG: &str = "{tag}";
    /// Without a time in the file.
    pub const SECONDS: u32 = 10;
    pub const MOST_SECONDS: u32 = 3600;
}

fn seconds<'de, D: Deserializer<'de>>(value: D) -> Result<Option<u32>, D::Error> {
    let most = SavedStep::MOST_SECONDS;
    (u32::deserialize(value).ok())
        .filter(|seconds| (1..=most).contains(seconds))
        .map(Some)
        .ok_or_else(|| de::Error::custom(format!("seconds must be a number from 1 to {most}")))
}
