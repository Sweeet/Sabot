//! Logon steps: wait for something, send something, and so on, once the device is ready. They log
//! in where a device asks for it in the terminal.

use std::fmt;
use std::time::Duration;

use tokio::runtime::Handle;
use tokio::sync::{mpsc, oneshot};
use tokio::task::AbortHandle;

use crate::expect::{Expect, Expected, Listener, NoMatch};
use crate::{Answer, LogonValue, Pattern, Question, Secret, Tl1Code};

/// How long a device has to print nothing before a step that waits for nothing.
const QUIET: Duration = Duration::from_secs(1);

/// How much of a device's reason to show.
const LONGEST_REASON: usize = 200;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LogonStep {
    pub wait_for: WaitFor,
    /// Can be empty, to only check that the step before it worked.
    pub send: Vec<LogonPart>,
    /// How long to wait.
    pub at_most: Duration,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum WaitFor {
    /// For devices that show no prompt: until nothing was printed for a moment.
    Quiet,
    /// Without regard to capital letters.
    Text(String),
    /// See [`Expected::Prompt`].
    Prompt,
    /// The reply to the TL1 command that the last step sent. If the device denies the command, the
    /// steps stop.
    Tl1Reply,
}

/// A piece of what a step sends.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum LogonPart {
    Text(String),
    /// Asked for with [`Question::Logon`] when the step gets there.
    Value(LogonValue),
    /// A tag for a TL1 command, for [`WaitFor::Tl1Reply`].
    Tag,
}

/// How the logon steps of a connection are going.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LogonStatus {
    /// The step that they are at, starting from 1.
    pub step: usize,
    pub count: usize,
    pub state: LogonState,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum LogonState {
    Running,
    Done,
    /// The rest was not sent. The terminal stays open.
    Stopped(LogonStop),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum LogonStop {
    TimedOut {
        wait_for: WaitFor,
        after: Duration,
    },
    /// The device denied the TL1 command, for this reason.
    Denied(String),
    /// Something was typed, or [`crate::Session::stop_logon`] was called.
    ByUser,
    /// The connection ended first.
    Closed,
    /// It waits for a text that can't be searched for.
    Invalid(String),
}

impl fmt::Display for LogonStop {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::TimedOut { wait_for, after } => {
                match wait_for {
                    WaitFor::Quiet => f.write_str("The device did not stop printing")?,
                    WaitFor::Text(text) => write!(f, "The device did not show \"{text}\"")?,
                    WaitFor::Prompt => f.write_str("The device did not show a prompt")?,
                    WaitFor::Tl1Reply => f.write_str("The device did not reply")?,
                }
                match after.as_secs() {
                    1 => f.write_str(" within 1 second."),
                    seconds => write!(f, " within {seconds} seconds."),
                }
            }
            Self::Denied(why) if why.is_empty() => f.write_str("The device denied the command."),
            Self::Denied(why) => write!(f, "The device denied the command: {why}"),
            Self::ByUser => f.write_str("You took over."),
            Self::Closed => f.write_str("The connection ended."),
            Self::Invalid(why) => write!(f, "The text to wait for can't be used: {why}."),
        }
    }
}

/// What the steps want from the session.
pub(crate) enum Turn {
    Step(usize),
    Ask(Question, oneshot::Sender<Answer>),
    Send(Vec<Piece>),
    /// The last one.
    End(LogonState),
}

#[derive(Clone)]
pub(crate) enum Piece {
    Text(String),
    Secret(Secret),
}

/// Steps that are running. Dropping this stops them, and nothing more is sent.
pub(crate) struct Logon {
    turns: mpsc::UnboundedReceiver<Turn>,
    pub(crate) step: usize,
    pub(crate) count: usize,
    task: AbortHandle,
}

impl Logon {
    /// The listener has to hear everything that the device prints from now on.
    pub(crate) fn start(steps: Vec<LogonStep>, runtime: &Handle) -> (Self, Listener) {
        let (expect, listener) = Expect::new(runtime);
        let (sender, turns) = mpsc::unbounded_channel();
        let count = steps.len();
        let task = runtime.spawn(async move {
            let end = match run(steps, expect, &sender).await {
                Ok(()) => LogonState::Done,
                Err(stop) => LogonState::Stopped(stop),
            };
            let _ = sender.send(Turn::End(end));
        });
        let logon = Self {
            turns,
            step: 1,
            count,
            task: task.abort_handle(),
        };
        (logon, listener)
    }
}

impl Drop for Logon {
    fn drop(&mut self) {
        self.task.abort();
    }
}

pub(crate) async fn next_turn(logon: &mut Option<Logon>) -> Turn {
    match logon {
        Some(logon) => {
            let stopped = Turn::End(LogonState::Stopped(LogonStop::Closed));
            logon.turns.recv().await.unwrap_or(stopped)
        }
        None => std::future::pending().await,
    }
}

async fn run(
    steps: Vec<LogonStep>,
    mut expect: Expect,
    session: &mpsc::UnboundedSender<Turn>,
) -> Result<(), LogonStop> {
    let mut tag = 0;
    let mut values: Vec<(LogonValue, Secret)> = vec![];
    for (index, step) in steps.into_iter().enumerate() {
        let _ = session.send(Turn::Step(index + 1));
        wait(&mut expect, &step, tag).await?;
        if step.send.contains(&LogonPart::Tag) {
            tag += 1;
        }
        let mut pieces = vec![];
        for part in step.send {
            pieces.push(match part {
                LogonPart::Text(text) => Piece::Text(text),
                LogonPart::Tag => Piece::Text(tag.to_string()),
                LogonPart::Value(value) => {
                    let known = values.iter().find(|(known, _)| *known == value);
                    let text = match known {
                        Some((_, text)) => text.clone(),
                        None => {
                            let text = ask(value.clone(), session).await?;
                            values.push((value.clone(), text.clone()));
                            text
                        }
                    };
                    match value.hidden {
                        true => Piece::Secret(text),
                        false => Piece::Text(text.text().into()),
                    }
                }
            });
        }
        if !pieces.is_empty() {
            let _ = session.send(Turn::Send(pieces));
        }
    }
    Ok(())
}

async fn wait(expect: &mut Expect, step: &LogonStep, tag: u64) -> Result<(), LogonStop> {
    let expected = match &step.wait_for {
        WaitFor::Quiet => Expected::Quiet(QUIET),
        WaitFor::Text(text) => Expected::Text(Pattern {
            text: text.clone(),
            ..Pattern::default()
        }),
        WaitFor::Prompt => Expected::Prompt,
        WaitFor::Tl1Reply => Expected::Tl1Reply {
            tag: tag.to_string(),
        },
    };
    loop {
        let found = expect.wait(std::slice::from_ref(&expected), step.at_most);
        let found = found.await.map_err(|why| match why {
            NoMatch::TimedOut => LogonStop::TimedOut {
                wait_for: step.wait_for.clone(),
                after: step.at_most,
            },
            NoMatch::Closed => LogonStop::Closed,
            NoMatch::Invalid(_, error) => LogonStop::Invalid(error.to_string()),
        })?;
        match found.reply {
            Some(reply) if reply.code == Tl1Code::Denied => {
                let words: Vec<&str> = (reply.lines.iter())
                    .flat_map(|line| line.split_whitespace())
                    .collect();
                let reason = words.join(" ").chars().take(LONGEST_REASON).collect();
                return Err(LogonStop::Denied(reason));
            }
            // The result comes later, with the same tag.
            Some(reply) if reply.code == Tl1Code::Delayed => {}
            _ => return Ok(()),
        }
    }
}

async fn ask(
    value: LogonValue,
    session: &mpsc::UnboundedSender<Turn>,
) -> Result<Secret, LogonStop> {
    let (sender, answer) = oneshot::channel();
    let _ = session.send(Turn::Ask(Question::Logon(value), sender));
    match answer.await {
        Ok(Answer::Login(texts)) => texts.into_iter().next().ok_or(LogonStop::ByUser),
        _ => Err(LogonStop::ByUser),
    }
}
