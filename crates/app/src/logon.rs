//! Logon steps, from how they are saved to how a session runs them.

use std::time::Duration;

use engine::{LogonPart, LogonStep, LogonValue, WaitFor};
use settings::{Credentials, SavedStep, SecretKind, SessionSettings};

/// Gets the privileged prompt of a device that asks for one more password. The last step only
/// checks that it worked.
pub fn enable_login() -> Vec<SavedStep> {
    vec![
        step(SavedStep::PROMPT, "enable\r"),
        step("Password:", "{password}\r"),
        step(SavedStep::PROMPT, ""),
    ]
}

/// Logs in to a TL1 device. Its prompt can be anything, so this waits until it is quiet.
pub fn tl1_login() -> Vec<SavedStep> {
    vec![
        step("", "ACT-USER::{user}:{tag}::{password};"),
        step(SavedStep::REPLY, ""),
    ]
}

pub fn step(wait_for: &str, send: &str) -> SavedStep {
    SavedStep {
        wait_for: wait_for.into(),
        send: send.into(),
        ..SavedStep::default()
    }
}

/// Adds steps after others. A last one that only waits for what comes next would take it away.
pub fn join(mut steps: Vec<SavedStep>, more: Vec<SavedStep>) -> Vec<SavedStep> {
    if let (Some(last), Some(next)) = (steps.last(), more.first())
        && last.send.is_empty()
        && last.wait_for == next.wait_for
    {
        steps.pop();
    }
    steps.extend(more);
    steps
}

/// The steps of a session. `session` is its ID, so that a password which is kept or refused only
/// counts for this one.
pub fn steps(
    session: &str,
    settings: &SessionSettings,
    credentials: &Credentials,
) -> Vec<LogonStep> {
    let saved = settings.logon_steps.iter().flatten().enumerate();
    saved
        .map(|(index, step)| LogonStep {
            wait_for: match step.wait_for.as_str() {
                "" => WaitFor::Quiet,
                SavedStep::PROMPT => WaitFor::Prompt,
                SavedStep::REPLY => WaitFor::Tl1Reply,
                text => WaitFor::Text(text.into()),
            },
            send: parts(session, settings, credentials, index, step),
            at_most: Duration::from_secs(step.seconds.unwrap_or(SavedStep::SECONDS).into()),
        })
        .collect()
}

fn parts(
    session: &str,
    settings: &SessionSettings,
    credentials: &Credentials,
    index: usize,
    step: &SavedStep,
) -> Vec<LogonPart> {
    let filled = |text: &Option<String>| text.clone().filter(|text| !text.is_empty());
    let credential = filled(
        step.credential
            .as_ref()
            .map_or(&settings.credential, |_| &step.credential),
    );
    let known = credential.as_deref().and_then(|id| credentials.get(id));
    let mut parts = vec![];
    let mut rest = step.send.as_str();
    while !rest.is_empty() {
        let next = [SavedStep::USER, SavedStep::PASSWORD, SavedStep::TAG]
            .into_iter()
            .filter_map(|name| Some((rest.find(name)?, name)))
            .min();
        let Some((at, name)) = next else {
            parts.push(LogonPart::Text(rest.into()));
            break;
        };
        if at > 0 {
            parts.push(LogonPart::Text(rest[..at].into()));
        }
        rest = &rest[at + name.len()..];
        parts.push(match name {
            SavedStep::TAG => LogonPart::Tag,
            SavedStep::USER => {
                let user = known.and_then(|credential| filled(&credential.user));
                match user.or_else(|| filled(&settings.user)) {
                    Some(user) => LogonPart::Text(user),
                    None => LogonPart::Value(LogonValue {
                        id: value_id(session, None, "user"),
                        text: "User name".into(),
                        hidden: false,
                    }),
                }
            }
            _ => {
                // The passphrase of a key never goes to a device. One that was deleted is
                // reported when it is needed.
                let usable =
                    |credential: &settings::Credential| credential.kind == SecretKind::Password;
                let from = credential.as_deref().filter(|_| known.is_none_or(usable));
                let text = match step.wait_for.trim().trim_end_matches(':') {
                    "" | SavedStep::PROMPT | SavedStep::REPLY => "Password",
                    text => text,
                };
                LogonPart::Value(LogonValue {
                    id: match from {
                        Some(_) => value_id(session, from, "password"),
                        None => value_id(session, None, &format!("{index} {}", step.wait_for)),
                    },
                    text: text.into(),
                    hidden: true,
                })
            }
        });
    }
    parts
}

fn value_id(session: &str, credential: Option<&str>, what: &str) -> String {
    format!("{}\n{session}\n{what}", credential.unwrap_or_default())
}

/// The ID of the saved credential that holds a value.
pub fn credential_of(value: &LogonValue) -> Option<&str> {
    value.id.split('\n').next().filter(|id| !id.is_empty())
}

#[cfg(test)]
mod tests {
    use settings::Credential;

    use super::*;

    fn credential(id: &str, user: Option<&str>, kind: SecretKind) -> Credential {
        Credential {
            id: id.into(),
            name: id.into(),
            user: user.map(Into::into),
            kind,
            ..Credential::default()
        }
    }

    fn values(steps: &[LogonStep]) -> Vec<&LogonValue> {
        let parts = steps.iter().flat_map(|step| &step.send);
        parts
            .filter_map(|part| match part {
                LogonPart::Value(value) => Some(value),
                _ => None,
            })
            .collect()
    }

    #[test]
    fn a_tl1_login_is_filled_in() {
        let credentials = Credentials {
            all: vec![credential("lab", Some("NOC"), SecretKind::Password)],
        };
        let mut settings = SessionSettings {
            user: Some("admin".into()),
            credential: Some("lab".into()),
            logon_steps: Some(tl1_login()),
            ..SessionSettings::default()
        };
        let run = steps("a", &settings, &credentials);
        let text = |text: &str| LogonPart::Text(text.into());
        assert_eq!(run[0].wait_for, WaitFor::Quiet);
        let password = values(&run)[0].clone();
        assert_eq!(credential_of(&password), Some("lab"));
        let expected = [
            text("ACT-USER::"),
            text("NOC"),
            text(":"),
            LogonPart::Tag,
            text("::"),
            LogonPart::Value(password),
            text(";"),
        ];
        assert_eq!(run[0].send, expected);
        assert_eq!(
            (&run[1].wait_for, run[1].send.len()),
            (&WaitFor::Tl1Reply, 0)
        );

        // A step can ask instead, also when the session has a credential.
        let mut asks = settings.clone();
        asks.logon_steps.as_mut().unwrap()[0].credential = Some(String::new());
        let run = steps("a", &asks, &credentials);
        assert_eq!(credential_of(values(&run)[0]), None);

        // Without a credential, the session's user is known and the password is asked for.
        settings.credential = None;
        let run = steps("a", &settings, &credentials);
        assert_eq!(run[0].send[1], text("admin"));
        assert_eq!(credential_of(values(&run)[0]), None);
    }

    #[test]
    fn each_step_can_have_its_own_credential() {
        let credentials = Credentials {
            all: vec![
                credential("lab", Some("admin"), SecretKind::Password),
                credential("key", None, SecretKind::Passphrase),
            ],
        };
        let with = |credential: &str| SavedStep {
            credential: Some(credential.into()),
            seconds: Some(60),
            ..step("Password:", "{password}\r")
        };
        let settings = SessionSettings {
            credential: Some("key".into()),
            logon_steps: Some(vec![
                step("login:", "{user}\r"),
                step("Password:", "{password}\r"),
                step("Password:", "{password}\r"),
                with("lab"),
                with("lab"),
                with("gone"),
                step("{other}", "{other}"),
            ]),
            ..SessionSettings::default()
        };
        let run = steps("a", &settings, &credentials);
        let all = values(&run);
        // A passphrase is never sent, so the first three are asked for. They can all differ.
        let from: Vec<_> = all.iter().map(|value| credential_of(value)).collect();
        assert_eq!(
            from,
            [None, None, None, Some("lab"), Some("lab"), Some("gone")]
        );
        assert_ne!(all[1], all[2]);
        assert_eq!(all[3], all[4]);
        assert_eq!((all[0].hidden, &*all[1].text), (false, "Password"));
        assert_eq!(run[3].at_most, Duration::from_secs(60));
        assert_eq!(run[6].send, [LogonPart::Text("{other}".into())]);
    }

    #[test]
    fn joined_steps_wait_once() {
        let both = join(enable_login(), enable_login());
        assert_eq!(both.len(), 5);
        assert_eq!(join(vec![], tl1_login()), tl1_login());
    }
}
