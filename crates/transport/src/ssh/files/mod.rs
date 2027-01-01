//! Files on a device, over the SSH connection of a session.
//!
//! Nothing is sent to the device before [`Files::open`]. SFTP is tried first, and then `scp` with
//! shell commands for everything else. Everything runs on the network threads, so the futures here
//! can be awaited anywhere.

mod listing;
mod path;
mod scp;
mod sftp;
mod transfer;

use std::future::Future;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::SystemTime;
use std::{fmt, io};

use russh::client::Handle;
use tokio::sync::{Mutex, OnceCell, watch};

use super::{Client, printable};
use scp::Scp;
use sftp::Sftp;

pub use path::{RemotePath, shown};
pub use transfer::{Existing, Progress, Summary, Transfer, TransferState};

type Result<T> = std::result::Result<T, FileError>;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum FileError {
    /// The device has neither SFTP nor SCP, or doesn't let this connection use them.
    Unsupported,
    Cancelled,
    /// The connection is gone, so nothing else will work either.
    Lost,
    /// What went wrong, as a sentence.
    Failed(String),
}

impl fmt::Display for FileError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Unsupported => "This device doesn't offer file transfer.",
            Self::Cancelled => "This was cancelled.",
            Self::Lost => "The connection was lost.",
            Self::Failed(why) => why,
        })
    }
}

impl std::error::Error for FileError {}

/// An error of this computer.
impl From<io::Error> for FileError {
    fn from(error: io::Error) -> Self {
        failed(match error.kind() {
            io::ErrorKind::PermissionDenied => "This computer doesn't allow it.".into(),
            io::ErrorKind::StorageFull => "This computer's disk is full.".into(),
            io::ErrorKind::NotFound => "It isn't there any more on this computer.".into(),
            _ => format!("This computer reported: {error}."),
        })
    }
}

fn failed(why: impl Into<String>) -> FileError {
    FileError::Failed(why.into())
}

/// An error in the device's own words, if it has any.
fn device_says(words: &[u8]) -> FileError {
    let words = printable(&String::from_utf8_lossy(words));
    let words: Vec<&str> = words.split_whitespace().collect();
    let words: String = words.join(" ").chars().take(200).collect();
    match words.trim_end_matches('.') {
        "" => failed("The device refused, and gave no reason."),
        words => failed(format!("The device says: {words}.")),
    }
}

/// What can be done with the device's files.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Access {
    /// Folders can be listed. This is the one that the user starts in.
    Browse { home: RemotePath, over_scp: bool },
    /// Files can be copied, but the user has to know their paths.
    TypePath,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Folder,
    File,
    /// Such as a socket, or a link that leads nowhere.
    Other,
}

/// One line of a folder listing.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Entry {
    pub name: Vec<u8>,
    /// For a link, the kind of what it leads to.
    pub kind: Kind,
    pub link: bool,
    pub size: Option<u64>,
    pub modified: Option<SystemTime>,
}

/// Something on the device that is copied or deleted.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RemoteItem {
    pub path: RemotePath,
    pub kind: Kind,
    pub link: bool,
    pub size: Option<u64>,
}

impl RemoteItem {
    pub fn new(folder: &RemotePath, entry: &Entry) -> Self {
        Self {
            path: folder.join(&entry.name),
            kind: entry.kind,
            link: entry.link,
            size: entry.size,
        }
    }

    /// A file whose path was typed.
    pub fn file(path: RemotePath) -> Self {
        Self {
            path,
            kind: Kind::File,
            link: false,
            size: None,
        }
    }
}

/// The files of one connection. Clones share it, and keeping one doesn't keep the connection open.
#[derive(Clone)]
pub struct Files(Arc<Inner>);

struct Inner {
    handle: Arc<Handle<Client>>,
    runtime: tokio::runtime::Handle,
    device: OnceCell<Device>,
    /// Held by the transfer that is copying.
    turn: Arc<Mutex<()>>,
}

enum Device {
    Sftp { sftp: Sftp, home: RemotePath },
    Scp(Scp),
}

impl fmt::Debug for Files {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Files")
    }
}

impl Files {
    /// Call this on the network runtime.
    pub(super) fn new(handle: Arc<Handle<Client>>) -> Self {
        Self(Arc::new(Inner {
            handle,
            runtime: tokio::runtime::Handle::current(),
            device: OnceCell::new(),
            turn: Arc::default(),
        }))
    }

    /// Finds out what the device can do. The answer is remembered, unless it was an error.
    pub fn open(&self) -> impl Future<Output = Result<Access>> + Send + use<> {
        self.run(|inner| async move { Ok(inner.device().await?.access()) })
    }

    /// The folder's entries, in no order.
    pub fn list(
        &self,
        folder: RemotePath,
    ) -> impl Future<Output = Result<Vec<Entry>>> + Send + use<> {
        self.run(|inner| async move { inner.device().await?.list(&folder).await })
    }

    pub fn create_folder(
        &self,
        folder: RemotePath,
    ) -> impl Future<Output = Result<()>> + Send + use<> {
        self.run(|inner| async move { inner.device().await?.create_folder(&folder).await })
    }

    /// Never replaces anything.
    pub fn rename(
        &self,
        from: RemotePath,
        to: RemotePath,
    ) -> impl Future<Output = Result<()>> + Send + use<> {
        self.run(|inner| async move { inner.device().await?.rename(&from, &to).await })
    }

    /// Deletes folders with everything in them, and links without what they lead to.
    pub fn delete(
        &self,
        items: Vec<RemoteItem>,
    ) -> impl Future<Output = Result<()>> + Send + use<> {
        self.run(|inner| async move {
            let device = inner.device().await?;
            for item in &items {
                device.delete(item).await?;
            }
            Ok(())
        })
    }

    /// Copies files and folders into a folder on this computer, which is created if needed.
    pub fn download(&self, items: Vec<RemoteItem>, to: PathBuf) -> Transfer {
        self.transfer(transfer::Job::Download { items, to })
    }

    /// Copies files and folders from this computer into a folder on the device.
    pub fn upload(&self, items: Vec<PathBuf>, to: RemotePath) -> Transfer {
        self.transfer(transfer::Job::Upload { items, to })
    }

    fn transfer(&self, job: transfer::Job) -> Transfer {
        let (transfer, running) = transfer::start(job, self.0.clone());
        self.0.runtime.spawn(running);
        transfer
    }

    fn run<T, F, W>(&self, work: W) -> impl Future<Output = Result<T>> + Send + use<T, F, W>
    where
        T: Send + 'static,
        F: Future<Output = Result<T>> + Send + 'static,
        W: FnOnce(Arc<Inner>) -> F,
    {
        let running = self
            .0
            .runtime
            .spawn(self.0.clone().explained(work(self.0.clone())));
        // This fails only if the work panicked.
        async move { running.await.unwrap_or(Err(FileError::Lost)) }
    }
}

impl Inner {
    async fn device(&self) -> Result<&Device> {
        self.device
            .get_or_try_init(|| Device::open(&self.handle))
            .await
    }

    /// A lost connection shows up as all sorts of errors.
    async fn explained<T>(self: Arc<Self>, work: impl Future<Output = Result<T>>) -> Result<T> {
        work.await.map_err(|error| match error {
            FileError::Cancelled => error,
            _ if self.handle.is_closed() => FileError::Lost,
            _ => error,
        })
    }
}

impl Device {
    async fn open(handle: &Arc<Handle<Client>>) -> Result<Self> {
        if let Some((sftp, home)) = Sftp::open(handle).await? {
            return Ok(Self::Sftp { sftp, home });
        }
        Ok(Self::Scp(Scp::open(handle.clone()).await?))
    }

    fn access(&self) -> Access {
        let (home, over_scp) = match self {
            Self::Sftp { home, .. } => (Some(home), false),
            Self::Scp(scp) => (scp.home(), true),
        };
        match home.cloned() {
            Some(home) => Access::Browse { home, over_scp },
            None => Access::TypePath,
        }
    }

    fn can_list(&self) -> bool {
        self.access() != Access::TypePath
    }

    async fn list(&self, folder: &RemotePath) -> Result<Vec<Entry>> {
        match self {
            Self::Sftp { sftp, .. } => sftp.list(folder).await,
            Self::Scp(scp) => scp.list(folder).await,
        }
    }

    async fn create_folder(&self, folder: &RemotePath) -> Result<()> {
        match self {
            Self::Sftp { sftp, .. } => sftp.create_folder(folder).await,
            Self::Scp(scp) => scp.create_folder(folder).await,
        }
    }

    async fn rename(&self, from: &RemotePath, to: &RemotePath) -> Result<()> {
        match self {
            Self::Sftp { sftp, .. } => sftp.rename(from, to).await,
            Self::Scp(scp) => scp.rename(from, to).await,
        }
    }

    async fn delete(&self, item: &RemoteItem) -> Result<()> {
        // Nobody means this, and nothing could bring it back.
        if item.path.parent().is_none() {
            return Err(failed("The top folder can't be deleted."));
        }
        match self {
            Self::Sftp { sftp, .. } => sftp.delete(item).await,
            Self::Scp(scp) => scp.delete(item).await,
        }
    }

    /// Calls `copied` with the size of every piece.
    async fn download(
        &self,
        from: &RemoteItem,
        to: &mut tokio::fs::File,
        copied: &(dyn Fn(u64) + Sync),
        cancel: &Cancel,
    ) -> Result<()> {
        match self {
            Self::Sftp { sftp, .. } => sftp.download(from, to, copied, cancel).await,
            Self::Scp(scp) => scp.download(&from.path, to, copied, cancel).await,
        }
    }

    /// Calls `copied` with the size of every piece. What is left of a file that couldn't be
    /// finished is deleted, if the device lets us.
    async fn upload(
        &self,
        from: &mut tokio::fs::File,
        to: &RemotePath,
        copied: &(dyn Fn(u64) + Sync),
        cancel: &Cancel,
    ) -> Result<()> {
        match self {
            Self::Sftp { sftp, .. } => sftp.upload(from, to, copied, cancel).await,
            Self::Scp(scp) => scp.upload(from, to, copied, cancel).await,
        }
    }
}

/// Says when the user wants a transfer to stop.
#[derive(Clone)]
struct Cancel(watch::Receiver<bool>);

impl Cancel {
    /// Runs `work` until it is done or cancelled.
    async fn or<T>(&self, work: impl Future<Output = Result<T>>) -> Result<T> {
        let mut cancelled = self.0.clone();
        tokio::select! {
            biased;
            Ok(_) = cancelled.wait_for(|cancelled| *cancelled) => Err(FileError::Cancelled),
            result = work => result,
        }
    }
}
