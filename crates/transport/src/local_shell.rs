//! A shell on this computer: a PTY on macOS and Linux, ConPTY on Windows.
//!
//! PTY reads, writes and waits all block, so each has its own thread, and a control thread ties
//! them together. None of them wakes up while the session is idle.

use std::error::Error;
use std::io::{ErrorKind, Read, Write};
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::thread;
use std::time::Duration;

use portable_pty::{ChildKiller, CommandBuilder, MasterPty, PtySize, native_pty_system};
use tokio::sync::{mpsc, oneshot, watch};

use crate::{CloseReason, Event, Input, Link, MAX_OUTPUT, Transport, WindowSize};

/// How long output must stay quiet after the shell ends before we stop waiting for more. It only
/// matters when a background job still holds the terminal open.
const QUIET_AFTER_EXIT: Duration = Duration::from_millis(250);

pub(crate) type Result<T> = std::result::Result<T, Box<dyn Error + Send + Sync>>;

/// The user's own shell when `program` is `None`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct LocalShell {
    pub program: Option<String>,
    pub args: Vec<String>,
    /// Start `program` as a login shell, without `args`, so that it reads the user's profile. An
    /// app opened from the macOS Dock has almost no `PATH` without it. Windows has no such thing.
    pub login: bool,
}

impl Transport for LocalShell {
    fn start(self: Box<Self>, link: Link) {
        let events = link.events.clone();
        if let Err(error) = spawn("shell-control", move || control_thread(*self, link)) {
            // The queue is still empty, so there is room.
            let _ = events.try_send(Event::Closed(CloseReason::Failed(error.to_string())));
        }
    }
}

struct Shell {
    master: Box<dyn MasterPty + Send>,
    reader: Box<dyn Read + Send>,
    writer: Box<dyn Write + Send>,
    killer: Box<dyn ChildKiller + Send + Sync>,
    /// The exit code, or nothing if it could not be read.
    exited: oneshot::Receiver<u32>,
}

impl Shell {
    fn open(shell: LocalShell, size: WindowSize) -> Result<Self> {
        let pty = native_pty_system().openpty(pty_size(size))?;
        let reader = pty.master.try_clone_reader()?;
        let writer = pty.master.take_writer()?;

        let mut command = match shell.program {
            // portable-pty starts a login shell only for its default program, which is `SHELL`.
            // It would quietly use another shell if this one were missing.
            Some(program) if shell.login && cfg!(unix) => {
                if !Path::new(&program).is_file() {
                    return Err(format!("{program} is not on this computer").into());
                }
                let mut command = CommandBuilder::new_default_prog();
                command.env("SHELL", program);
                command
            }
            Some(program) => {
                let mut command = CommandBuilder::new(program);
                command.args(shell.args);
                command
            }
            None => CommandBuilder::new_default_prog(),
        };
        command.env("TERM", "xterm-256color");
        // How programs learn that 24-bit color works.
        command.env("COLORTERM", "truecolor");
        let mut child = pty.slave.spawn_command(command)?;
        let mut killer = child.clone_killer();

        let (report_exit, exited) = oneshot::channel();
        let waiter = spawn("shell-wait", move || {
            if let Ok(status) = child.wait() {
                let _ = report_exit.send(status.exit_code());
            }
        });
        if let Err(error) = waiter {
            let _ = killer.kill();
            return Err(error);
        }
        Ok(Self {
            master: pty.master,
            reader,
            writer,
            killer,
            exited,
        })
    }
}

fn control_thread(shell: LocalShell, link: Link) {
    let Link {
        events,
        input,
        size,
    } = link;
    let runtime = match tokio::runtime::Builder::new_current_thread()
        .enable_time()
        .build()
    {
        Ok(runtime) => runtime,
        Err(error) => {
            let failed = CloseReason::Failed(error.to_string());
            let _ = events.blocking_send(Event::Closed(failed));
            return;
        }
    };
    runtime.block_on(async {
        let reason = match control(shell, &events, input, size).await {
            Ok(reason) => reason,
            Err(error) => CloseReason::Failed(error.to_string()),
        };
        // This fails when the session closed first and nobody is listening.
        let _ = events.send(Event::Closed(reason)).await;
    });
}

async fn control(
    shell: LocalShell,
    events: &mpsc::Sender<Event>,
    input: mpsc::UnboundedReceiver<Input>,
    mut size: watch::Receiver<WindowSize>,
) -> Result<CloseReason> {
    let first_size = *size.borrow_and_update();
    let Shell {
        master,
        reader,
        writer,
        mut killer,
        mut exited,
    } = Shell::open(shell, first_size)?;
    let _ = events.send(Event::Opened).await;

    let reads = Arc::new(AtomicU64::new(0));
    let (reader_running, mut reader_ended) = oneshot::channel();
    let (_writer_wanted, stop_writer) = oneshot::channel();
    let threads = spawn("shell-read", {
        let (reads, events) = (reads.clone(), events.clone());
        move || read_output(reader, events, &reads, reader_running)
    })
    .and_then(|()| {
        spawn("shell-write", move || {
            write_input(writer, input, stop_writer)
        })
    });
    if let Err(error) = threads {
        let _ = killer.kill();
        return Err(error);
    }

    let exit = loop {
        tokio::select! {
            exit = &mut exited => break exit,
            changed = size.changed() => {
                if changed.is_err() {
                    // portable-pty 0.9.0 reports success as an error here on Windows. Closing the
                    // PTY ends whatever this misses.
                    let _ = killer.kill();
                    return Ok(CloseReason::Requested);
                }
                let latest = pty_size(*size.borrow_and_update());
                // A failure means the shell is ending, which `exited` reports.
                let _ = master.resize(latest);
            }
        }
    };

    // Windows ends the output only once the PTY is closed. This can block until the output is
    // read, which the reader thread keeps doing.
    drop(master);
    loop {
        let before = reads.load(Ordering::Relaxed);
        tokio::select! {
            _ = &mut reader_ended => break,
            () = tokio::time::sleep(QUIET_AFTER_EXIT) => {
                let all_taken = events.capacity() == events.max_capacity();
                let quiet = reads.load(Ordering::Relaxed) == before && all_taken;
                if quiet || events.is_closed() {
                    break;
                }
            }
        }
    }
    Ok(match exit {
        Ok(code) => CloseReason::Exited { code },
        Err(_) => CloseReason::Failed("could not read how the shell ended".into()),
    })
}

/// `_running` is dropped when this returns, which tells the control thread.
fn read_output(
    mut reader: Box<dyn Read + Send>,
    events: mpsc::Sender<Event>,
    reads: &AtomicU64,
    _running: oneshot::Sender<()>,
) {
    let mut buffer = vec![0; MAX_OUTPUT];
    loop {
        match reader.read(&mut buffer) {
            Ok(0) => return,
            Ok(count) => {
                reads.fetch_add(1, Ordering::Relaxed);
                let output = Event::Output(buffer[..count].to_vec());
                // Older Windows versions can't close a PTY until its output has been read, so
                // there we keep reading after the session has gone.
                if events.blocking_send(output).is_err() && !cfg!(windows) {
                    return;
                }
            }
            Err(error) if error.kind() == ErrorKind::Interrupted => {}
            Err(_) => return,
        }
    }
}

fn write_input(
    mut writer: Box<dyn Write + Send>,
    mut input: mpsc::UnboundedReceiver<Input>,
    mut stop: oneshot::Receiver<()>,
) {
    let Ok(runtime) = tokio::runtime::Builder::new_current_thread().build() else {
        return;
    };
    loop {
        let next = runtime.block_on(async {
            tokio::select! {
                biased;
                _ = &mut stop => None,
                bytes = input.recv() => bytes,
            }
        });
        let bytes = match next {
            Some(Input::Bytes(bytes)) => bytes,
            Some(Input::Break | Input::KeepAlive) => continue,
            Some(Input::Report(sent)) => {
                sent.report();
                continue;
            }
            None => return,
        };
        if writer.write_all(&bytes).is_err() || writer.flush().is_err() {
            return;
        }
    }
}

fn pty_size(size: WindowSize) -> PtySize {
    PtySize {
        rows: size.rows,
        cols: size.columns,
        pixel_width: 0,
        pixel_height: 0,
    }
}

pub(crate) fn spawn(name: &str, run: impl FnOnce() + Send + 'static) -> Result<()> {
    thread::Builder::new().name(name.into()).spawn(run)?;
    Ok(())
}
