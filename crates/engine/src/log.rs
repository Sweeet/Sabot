//! Session logs. Each one is written by its own thread, so a slow disk never holds up the session.

use std::io::{self, BufWriter, Write};
use std::path::PathBuf;
use std::sync::mpsc as std_mpsc;
use std::sync::{Arc, LazyLock};
use std::time::SystemTime;

use jiff::{Timestamp, tz::TimeZone};
use tokio::sync::{OwnedSemaphorePermit, Semaphore, mpsc, watch};

use crate::echo::Echo;
use crate::mask::{Masker, asks_for_secret};
use crate::{OUTPUT_QUEUE, PlainText, Secret, Size};

/// Where a log goes.
pub struct LogFile {
    /// To tell the user.
    pub path: PathBuf,
    pub file: Box<dyn Write + Send>,
    /// Start each line with the time when it was finished.
    pub timestamps: bool,
}

/// Creates the file on the log's own thread, where it can take its time.
pub(crate) type CreateLog = Box<dyn FnOnce() -> io::Result<LogFile> + Send>;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum LogStatus {
    Writing(PathBuf),
    /// Something went wrong, and nothing more is written. This is a sentence for the user.
    Failed(String),
}

enum Entry {
    /// The permit is given back once the text has been written.
    Output(Arc<[u8]>, OwnedSemaphorePermit),
    Echo(Echo),
    Resize(Size, u16),
    Hide(Secret),
}

/// The session's end of a log.
pub(crate) struct Log {
    /// `None` once it has been told to finish.
    entries: Option<std_mpsc::Sender<(SystemTime, Entry)>>,
    /// How much output may still wait for the disk.
    room: Arc<Semaphore>,
    statuses: mpsc::UnboundedReceiver<LogStatus>,
}

impl Log {
    pub(crate) fn start(create: CreateLog, text: PlainText, secrets: Vec<Secret>) -> Self {
        let (entries, waiting) = std_mpsc::channel();
        let (report, statuses) = mpsc::unbounded_channel();
        let running = Running::new();
        let failed = report.clone();
        let thread = std::thread::Builder::new()
            .name("log".into())
            .spawn(move || {
                let _running = running;
                if let Err(error) = write(create, text, secrets, &waiting, &report) {
                    let _ = report.send(LogStatus::Failed(error));
                }
            });
        if let Err(error) = thread {
            let _ = failed.send(LogStatus::Failed(format!(
                "Could not start the log: {error}."
            )));
        }
        Self {
            entries: Some(entries),
            room: Arc::new(Semaphore::new(OUTPUT_QUEUE)),
            statuses,
        }
    }

    pub(crate) fn is_running(&self) -> bool {
        self.entries.is_some()
    }

    /// Writes what is waiting, and then closes the file. Failures are still reported.
    pub(crate) fn finish(&mut self) {
        self.entries = None;
    }

    pub(crate) fn has_room(&self) -> bool {
        self.entries.is_none() || self.room.available_permits() > 0
    }

    /// Only when there is room.
    pub(crate) fn output(&self, bytes: Arc<[u8]>) {
        if let Ok(permit) = self.room.clone().try_acquire_owned() {
            self.send(Entry::Output(bytes, permit));
        }
    }

    pub(crate) fn echo(&self, echo: Echo) {
        self.send(Entry::Echo(echo));
    }

    pub(crate) fn hide(&self, secret: Secret) {
        self.send(Entry::Hide(secret));
    }

    pub(crate) fn resize(&self, size: Size, row: u16) {
        self.send(Entry::Resize(size, row));
    }

    fn send(&self, entry: Entry) {
        if let Some(entries) = &self.entries {
            // This fails only after an error, which has been reported.
            let _ = entries.send((SystemTime::now(), entry));
        }
    }
}

pub(crate) enum News {
    /// There is room for output again.
    Room,
    /// `None` once the file is closed.
    Status(Option<LogStatus>),
}

/// Losing the race in `select!` loses nothing.
pub(crate) async fn next_news(log: &mut Option<Log>) -> News {
    let Some(log) = log else {
        return std::future::pending().await;
    };
    let full = !log.has_room();
    tokio::select! {
        status = log.statuses.recv() => News::Status(status),
        // It is never closed.
        _ = log.room.acquire(), if full => News::Room,
    }
}

fn write(
    create: CreateLog,
    mut text: PlainText,
    secrets: Vec<Secret>,
    entries: &std_mpsc::Receiver<(SystemTime, Entry)>,
    report: &mpsc::UnboundedSender<LogStatus>,
) -> Result<(), String> {
    let LogFile {
        path,
        file,
        timestamps,
    } = create().map_err(|error| format!("Could not create the log: {error}."))?;
    let failed = |error| format!("Could not write to {}: {error}.", path.display());
    let _ = report.send(LogStatus::Writing(path.clone()));
    let mut file = BufWriter::new(file);
    let mut masker = Masker::new(secrets);
    let zone = TimeZone::system();
    let write_lines = |at, masker: &mut Masker, text: &mut PlainText, file: &mut BufWriter<_>| {
        let lines = text.take_lines();
        let time = (timestamps && !lines.is_empty()).then(|| timestamp(at, &zone));
        for line in lines {
            if let Some(time) = &time {
                file.write_all(time.as_bytes())?;
            }
            file.write_all(masker.mask(line).as_bytes())?;
            file.write_all(b"\n")?;
        }
        Ok(())
    };
    // The log can start at a prompt.
    hide_answer(&mut text);
    loop {
        // Whatever is written should be in the file soon, but not at the cost of many small writes.
        let entry = match entries.try_recv() {
            Err(std_mpsc::TryRecvError::Empty) => {
                file.flush().map_err(failed)?;
                entries.recv().ok()
            }
            entry => entry.ok(),
        };
        let Some((at, entry)) = entry else {
            break;
        };
        // Kept until the text has been written.
        let mut _permit = None;
        match entry {
            Entry::Output(bytes, permit) => {
                _permit = Some(permit);
                text.feed(&bytes);
                hide_answer(&mut text);
            }
            Entry::Echo(echo) => echo.log(&mut text),
            Entry::Resize(size, row) => text.resize(size, row),
            Entry::Hide(secret) => masker.hide(secret),
        }
        write_lines(at, &mut masker, &mut text, &mut file).map_err(failed)?;
    }
    text.end();
    write_lines(SystemTime::now(), &mut masker, &mut text, &mut file).map_err(failed)?;
    file.flush().map_err(failed)
}

/// In the computer's own time, and the same length for every line.
fn timestamp(at: SystemTime, zone: &TimeZone) -> String {
    let at = Timestamp::try_from(at).unwrap_or_default();
    (at.to_zoned_datetime(zone.clone()))
        .strftime("%Y-%m-%d %H:%M:%S%.3f ")
        .to_string()
}

/// Few devices show a password while it is typed, but those that do mustn't put it in the log. The
/// output pauses at a prompt, so what comes later in that line is the answer.
fn hide_answer(text: &mut PlainText) {
    if text.last_char() == Some(':') && asks_for_secret(&text.before_cursor()) {
        text.hide_rest();
    }
}

static RUNNING: LazyLock<watch::Sender<usize>> = LazyLock::new(|| watch::Sender::new(0));

/// Counts a log for as long as it is being written.
struct Running;

impl Running {
    fn new() -> Self {
        RUNNING.send_modify(|running| *running += 1);
        Self
    }
}

impl Drop for Running {
    fn drop(&mut self) {
        RUNNING.send_modify(|running| *running -= 1);
    }
}

/// Waits until every log is complete and closed, for when the app quits. Close the sessions too, or
/// this never returns.
pub async fn logs_finished() {
    // The sender is never dropped.
    let _ = RUNNING.subscribe().wait_for(|running| *running == 0).await;
}
