//! Copying files and folders, in the background.

use std::collections::HashSet;
use std::io::{self, ErrorKind};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use arc_swap::ArcSwap;
use futures::FutureExt as _;
use tempfile::{NamedTempFile, TempPath};
use tokio::sync::watch;
use tokio::task::spawn_blocking;

use super::path::local_name;
use super::{
    Cancel, Device, FileError, Inner, Kind, RemoteItem, RemotePath, Result, failed, shown,
};

pub(super) enum Job {
    Download { items: Vec<RemoteItem>, to: PathBuf },
    Upload { items: Vec<PathBuf>, to: RemotePath },
}

/// What to do with files that are there already.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Existing {
    Replace,
    Skip,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TransferState {
    /// Another one is copying.
    Waiting,
    /// Finding out what there is to copy.
    Listing,
    /// Some of the files are there already. It goes on after [`Transfer::answer`].
    Asking {
        existing: usize,
        files: usize,
        /// One of them.
        example: String,
    },
    Copying(Progress),
    Finished(Summary),
    Cancelled,
    /// It didn't get to copying, or the connection was lost.
    Failed(FileError),
}

impl TransferState {
    pub fn has_ended(&self) -> bool {
        matches!(self, Self::Finished(_) | Self::Cancelled | Self::Failed(_))
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Progress {
    /// The file that is being copied.
    pub name: String,
    /// How many have been copied before it.
    pub done: usize,
    pub files: usize,
    /// Of all files. The device may not tell the size of each.
    pub bytes: u64,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Summary {
    pub copied: usize,
    /// Because they were there already, or are no files.
    pub skipped: usize,
    /// Names, and what went wrong.
    pub failed: Vec<(String, FileError)>,
    /// What the first thing became on this computer, if it was a download.
    pub first: Option<PathBuf>,
}

/// A handle to a transfer. It goes on when this is dropped.
#[derive(Clone)]
pub struct Transfer {
    shared: Arc<Shared>,
    changes: watch::Receiver<()>,
}

struct Shared {
    state: ArcSwap<TransferState>,
    copied: AtomicU64,
    changed: watch::Sender<()>,
    cancel: watch::Sender<bool>,
    answer: watch::Sender<Option<Existing>>,
}

impl Transfer {
    pub fn state(&self) -> Arc<TransferState> {
        self.shared.state.load_full()
    }

    /// How many bytes have been copied.
    pub fn copied(&self) -> u64 {
        self.shared.copied.load(Ordering::Relaxed)
    }

    /// For [`TransferState::Asking`].
    pub fn answer(&self, existing: Existing) {
        self.shared.answer.send_replace(Some(existing));
    }

    /// The file that is being copied is removed again. The ones before it stay.
    pub fn cancel(&self) {
        self.shared.cancel.send_replace(true);
    }

    /// Waits for the next change. Several changes in a row can arrive as one.
    pub async fn changed(&mut self) {
        // The sender lives as long as this does.
        let _ = self.changes.changed().await;
    }
}

impl Shared {
    fn set(&self, state: TransferState) {
        self.state.store(Arc::new(state));
        self.changed.send_replace(());
    }

    fn add_copied(&self, bytes: u64) {
        self.copied.fetch_add(bytes, Ordering::Relaxed);
        self.changed.send_replace(());
    }
}

pub(super) fn start(
    job: Job,
    inner: Arc<Inner>,
) -> (Transfer, impl Future<Output = ()> + Send + 'static) {
    let (changed, changes) = watch::channel(());
    let shared = Arc::new(Shared {
        state: ArcSwap::from_pointee(TransferState::Waiting),
        copied: AtomicU64::new(0),
        changed,
        cancel: watch::Sender::new(false),
        answer: watch::Sender::new(None),
    });
    let transfer = Transfer {
        shared: shared.clone(),
        changes,
    };
    // It gets in line here, and not when its task first runs. Otherwise a later one could be first.
    let mut turn = Box::pin(inner.turn.clone().lock_owned());
    let mut at_once = turn.as_mut().now_or_never();
    let running = async move {
        let cancel = Cancel(shared.cancel.subscribe());
        let turn = async {
            Ok(match at_once.take() {
                Some(turn) => turn,
                None => turn.await,
            })
        };
        let work = async {
            let _turn = cancel.or(turn).await?;
            shared.set(TransferState::Listing);
            let device = cancel.or(inner.device()).await?;
            match job {
                Job::Download { items, to } => {
                    download(&inner, device, items, &to, &shared, &cancel).await
                }
                Job::Upload { items, to } => {
                    upload(&inner, device, items, &to, &shared, &cancel).await
                }
            }
        };
        let result = inner.clone().explained(work).await;
        shared.set(match result {
            Ok(summary) => TransferState::Finished(summary),
            Err(FileError::Cancelled) => TransferState::Cancelled,
            Err(error) => TransferState::Failed(error),
        });
    };
    (transfer, running)
}

/// One file to copy.
struct Planned<From, To> {
    from: From,
    to: To,
    name: String,
    size: u64,
    exists: bool,
}

struct Plan<From, To> {
    /// Each comes before the ones in it.
    folders: Vec<To>,
    files: Vec<Planned<From, To>>,
    summary: Summary,
}

impl<From, To> Plan<From, To> {
    fn new() -> Self {
        Self {
            folders: vec![],
            files: vec![],
            summary: Summary::default(),
        }
    }

    /// Asks what to do with files that are there already.
    async fn settle(&mut self, shared: &Shared, cancel: &Cancel) -> Result<()> {
        let existing = self.files.iter().filter(|file| file.exists).count();
        let Some(example) = self.files.iter().find(|file| file.exists) else {
            return Ok(());
        };
        shared.set(TransferState::Asking {
            existing,
            files: self.files.len(),
            example: example.name.clone(),
        });
        let mut answer = shared.answer.subscribe();
        let answered = async {
            let answer = answer.wait_for(Option::is_some).await;
            answer
                .map(|answer| *answer)
                .map_err(|_| FileError::Cancelled)
        };
        if cancel.or(answered).await? == Some(Existing::Skip) {
            self.files.retain(|file| !file.exists);
            self.summary.skipped += existing;
        }
        Ok(())
    }

    /// The files in order, each with what to show while it is copied.
    fn take_files(&mut self) -> Vec<(Progress, Planned<From, To>)> {
        let files = std::mem::take(&mut self.files);
        let (count, bytes) = (files.len(), files.iter().map(|file| file.size).sum());
        let progress = |done: usize, file: &Planned<From, To>| Progress {
            name: file.name.clone(),
            done,
            files: count,
            bytes,
        };
        (files.into_iter().enumerate())
            .map(|(done, file)| (progress(done, &file), file))
            .collect()
    }
}

impl Summary {
    /// Notes how a file went. Returns an error if the others would fail too.
    fn note(&mut self, name: String, result: Result<()>, inner: &Inner) -> Result<()> {
        match result {
            Ok(()) => self.copied += 1,
            Err(FileError::Cancelled) => return Err(FileError::Cancelled),
            Err(_) if inner.handle.is_closed() => return Err(FileError::Lost),
            Err(FileError::Lost) => return Err(FileError::Lost),
            Err(error) => self.failed.push((name, error)),
        }
        Ok(())
    }
}

async fn download(
    inner: &Inner,
    device: &Device,
    items: Vec<RemoteItem>,
    to: &Path,
    shared: &Shared,
    cancel: &Cancel,
) -> Result<Summary> {
    let mut plan = cancel.or(plan_download(device, items, to)).await?;
    plan.settle(shared, cancel).await?;
    let (to, folders) = (to.to_owned(), std::mem::take(&mut plan.folders));
    on_disk(move || {
        std::fs::create_dir_all(to)?;
        folders.iter().try_for_each(std::fs::create_dir_all)
    })
    .await?;
    let files = plan.take_files();
    let mut summary = plan.summary;
    for (progress, file) in files {
        shared.set(TransferState::Copying(progress));
        let result = download_file(device, &file, shared, cancel).await;
        summary.note(file.name, result, inner)?;
    }
    Ok(summary)
}

async fn plan_download(
    device: &Device,
    items: Vec<RemoteItem>,
    to: &Path,
) -> Result<Plan<RemoteItem, PathBuf>> {
    let mut plan = Plan::new();
    let mut names = LocalNames::default();
    let mut unread = vec![];
    for item in items {
        let path = names.choose(to, item.path.name());
        plan.summary.first.get_or_insert_with(|| path.clone());
        match item.kind {
            // Also a link, because it was chosen itself.
            Kind::Folder => unread.push((item.path, path)),
            Kind::File => plan.add_download(item, path),
            Kind::Other => plan.summary.skipped += 1,
        }
    }
    while let Some((folder, path)) = unread.pop() {
        for entry in device.list(&folder).await? {
            let item = RemoteItem::new(&folder, &entry);
            let path = names.choose(&path, &entry.name);
            match entry.kind {
                Kind::Folder if !entry.link => unread.push((item.path, path)),
                Kind::File => plan.add_download(item, path),
                _ => plan.summary.skipped += 1,
            }
        }
        plan.folders.push(path);
    }
    on_disk(move || {
        for file in &mut plan.files {
            file.exists = file.to.symlink_metadata().is_ok();
        }
        Ok(plan)
    })
    .await
}

impl Plan<RemoteItem, PathBuf> {
    fn add_download(&mut self, item: RemoteItem, to: PathBuf) {
        self.files.push(Planned {
            to,
            name: shown(item.path.name()),
            size: item.size.unwrap_or(0),
            from: item,
            exists: false,
        });
    }
}

/// Names that differ on the device can be the same here, such as `a` and `A` on Windows.
#[derive(Default)]
struct LocalNames(HashSet<(PathBuf, String)>);

impl LocalNames {
    fn choose(&mut self, folder: &Path, name: &[u8]) -> PathBuf {
        let name = local_name(name, cfg!(windows));
        let mut chosen = name.clone();
        let mut number = 2;
        while !self.0.insert((folder.into(), chosen.to_lowercase())) {
            let (stem, ending) = match name.rfind('.') {
                Some(dot) if dot > 0 => name.split_at(dot),
                _ => (&*name, ""),
            };
            chosen = format!("{stem} ({number}){ending}");
            number += 1;
        }
        folder.join(chosen)
    }
}

/// Writes to another name first, so that half a file never looks like a whole one.
async fn download_file(
    device: &Device,
    file: &Planned<RemoteItem, PathBuf>,
    shared: &Shared,
    cancel: &Cancel,
) -> Result<()> {
    let folder = file.to.parent().unwrap_or(Path::new("")).to_owned();
    let (part, path) = on_disk(move || new_part(&folder)).await?.into_parts();
    let mut part = tokio::fs::File::from_std(part);
    let copied = |bytes| shared.add_copied(bytes);
    (device.download(&file.from, &mut part, &copied, cancel)).await?;
    part.sync_all().await?;
    // Windows doesn't rename a file that is open.
    drop(part.into_std().await);
    let (to, exists) = (file.to.clone(), file.exists);
    on_disk(move || finish_part(path, &to, exists)).await
}

fn new_part(folder: &Path) -> io::Result<NamedTempFile> {
    let mut builder = tempfile::Builder::new();
    builder.prefix(".sabot-").suffix(".part");
    // Like any other new file. Otherwise only the user could read it.
    #[cfg(unix)]
    builder.permissions(std::os::unix::fs::PermissionsExt::from_mode(0o666));
    builder.tempfile_in(folder)
}

fn finish_part(part: TempPath, to: &Path, replace: bool) -> io::Result<()> {
    let result = match replace {
        true => part.persist(to),
        // The user hasn't been asked about a file that came in the meantime.
        false => part.persist_noclobber(to),
    };
    result.map_err(|error| error.error)
}

async fn upload(
    inner: &Inner,
    device: &Device,
    items: Vec<PathBuf>,
    to: &RemotePath,
    shared: &Shared,
    cancel: &Cancel,
) -> Result<Summary> {
    let mut plan = cancel.or(plan_upload(device, items, to)).await?;
    plan.settle(shared, cancel).await?;
    for folder in std::mem::take(&mut plan.folders) {
        cancel.or(device.create_folder(&folder)).await?;
    }
    let files = plan.take_files();
    let mut summary = plan.summary;
    for (progress, file) in files {
        shared.set(TransferState::Copying(progress));
        let result = async {
            let mut from = tokio::fs::File::open(&file.from).await?;
            let copied = |bytes| shared.add_copied(bytes);
            device.upload(&mut from, &file.to, &copied, cancel).await
        };
        summary.note(file.name.clone(), result.await, inner)?;
    }
    Ok(summary)
}

/// Something on this computer.
struct LocalEntry {
    path: PathBuf,
    /// As the device will know it. `None` if it can't be written as text.
    name: Option<Vec<u8>>,
    /// The size of a file, or `None` for a folder. Links to folders count as something else.
    found: io::Result<Option<u64>>,
}

impl LocalEntry {
    fn new(path: PathBuf, follow_folders: bool) -> Self {
        #[cfg(unix)]
        let name = path
            .file_name()
            .map(|name| std::os::unix::ffi::OsStrExt::as_bytes(name).to_vec());
        #[cfg(not(unix))]
        let name = (path.file_name())
            .and_then(|name| name.to_str())
            .map(|name| name.as_bytes().to_vec());
        let found = path.metadata().and_then(|about| {
            let is_link = || {
                path.symlink_metadata()
                    .is_ok_and(|about| about.is_symlink())
            };
            if about.is_file() {
                Ok(Some(about.len()))
            } else if about.is_dir() && (follow_folders || !is_link()) {
                Ok(None)
            } else {
                Err(ErrorKind::Unsupported.into())
            }
        });
        Self { path, name, found }
    }
}

async fn plan_upload(
    device: &Device,
    items: Vec<PathBuf>,
    to: &RemotePath,
) -> Result<Plan<PathBuf, RemotePath>> {
    let mut plan = Plan::new();
    let items = on_disk(move || {
        let items = items.into_iter();
        Ok(items.map(|path| LocalEntry::new(path, true)).collect())
    });
    let mut unread: Vec<(Vec<LocalEntry>, RemotePath, bool)> =
        vec![(items.await?, to.clone(), true)];
    while let Some((entries, folder, folder_exists)) = unread.pop() {
        let there = if folder_exists && device.can_list() {
            device.list(&folder).await?
        } else {
            vec![]
        };
        for entry in entries {
            let Some(name) = entry.name else {
                let error = failed("Its name can't be sent to the device.");
                let name = entry.path.to_string_lossy().into();
                plan.summary.failed.push((name, error));
                continue;
            };
            let path = folder.join(&name);
            let exists = there.iter().find(|entry| entry.name == name);
            match entry.found {
                Ok(Some(size)) => plan.files.push(Planned {
                    from: entry.path,
                    to: path,
                    name: shown(&name),
                    size,
                    exists: exists.is_some(),
                }),
                Ok(None) if !device.can_list() => {
                    let error = failed("This device only takes single files.");
                    plan.summary.failed.push((shown(&name), error));
                }
                Ok(None) => {
                    let exists = exists.is_some_and(|entry| entry.kind == Kind::Folder);
                    if !exists {
                        plan.folders.push(path.clone());
                    }
                    let local = entry.path;
                    let inside = on_disk(move || {
                        let entries = std::fs::read_dir(local)?;
                        entries
                            .map(|entry| Ok(LocalEntry::new(entry?.path(), false)))
                            .collect::<io::Result<_>>()
                    });
                    unread.push((inside.await?, path, exists));
                }
                Err(error) if error.kind() == ErrorKind::Unsupported => plan.summary.skipped += 1,
                Err(error) => plan.summary.failed.push((shown(&name), error.into())),
            }
        }
    }
    Ok(plan)
}

/// Runs something that waits for the disk, which would otherwise hold up every connection.
async fn on_disk<T: Send + 'static>(
    work: impl FnOnce() -> io::Result<T> + Send + 'static,
) -> Result<T> {
    match spawn_blocking(work).await {
        Ok(result) => Ok(result?),
        Err(error) => Err(io::Error::other(error).into()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_that_become_the_same_are_numbered() {
        let mut names = LocalNames::default();
        let folder = Path::new("folder");
        let mut choose = |name: &str| names.choose(folder, name.as_bytes());
        assert_eq!(choose("a.cfg"), folder.join("a.cfg"));
        assert_eq!(choose("A.cfg"), folder.join("A (2).cfg"));
        assert_eq!(choose("a.CFG"), folder.join("a (3).CFG"));
        assert_eq!(choose(".a"), folder.join(".a"));
        assert_eq!(choose(".A"), folder.join(".A (2)"));
    }
}
