//! SFTP, with the requests of russh-sftp and our own copying.

use std::future::Future;
use std::pin::Pin;
use std::time::{Duration, Instant};

use futures::stream::{FuturesOrdered, FuturesUnordered};
use futures::{StreamExt as _, TryStreamExt as _};
use russh::ChannelMsg;
use russh::client::Handle;
use russh_sftp::client::error::Error;
use russh_sftp::client::{Config, RawSftpSession};
use russh_sftp::protocol::{
    FileAttributes, FileType, OpenFlags, SftpHandle, SftpString, StatusCode,
};
use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
use tokio::time::timeout;

use super::path::is_name;
use super::{
    Cancel, Client, Entry, FileError, Kind, RemoteItem, RemotePath, Result, device_says, failed,
};

/// For the device to start SFTP. Some never answer a request that they don't know.
const OPEN_TIMEOUT: Duration = Duration::from_secs(15);
/// For one answer. Flash memory can be slow.
const REPLY_TIMEOUT_SECS: u64 = 60;
/// The largest piece that every server takes.
const PIECE: u32 = 32 * 1024;
/// How many links are looked up at a time.
const LOOKUPS: usize = 16;

pub(super) struct Sftp(RawSftpSession);

impl Sftp {
    /// Also returns the folder that the user starts in. `None` if the device has no SFTP.
    pub(super) async fn open(handle: &Handle<Client>) -> Result<Option<(Self, RemotePath)>> {
        let mut channel = match timeout(OPEN_TIMEOUT, handle.channel_open_session()).await {
            Ok(Ok(channel)) => channel,
            // It may allow only the terminal.
            _ => return Err(FileError::Unsupported),
        };
        let accepted = async {
            channel.request_subsystem(true, "sftp").await.ok()?;
            loop {
                match channel.wait().await? {
                    ChannelMsg::Success => return Some(()),
                    ChannelMsg::Failure | ChannelMsg::Close | ChannelMsg::Eof => return None,
                    _ => {}
                }
            }
        };
        if !matches!(timeout(OPEN_TIMEOUT, accepted).await, Ok(Some(()))) {
            let _ = channel.close().await;
            return Ok(None);
        }
        let config = Config {
            request_timeout_secs: REPLY_TIMEOUT_SECS,
            ..Config::default()
        };
        let sftp = RawSftpSession::new_with_config(channel.into_stream(), config);
        // Some accept the request and then have no program for it.
        if !matches!(timeout(OPEN_TIMEOUT, sftp.init()).await, Ok(Ok(_))) {
            return Ok(None);
        }
        let home = sftp.realpath(".").await.map_err(explain)?;
        let home = (home.files.into_iter().next())
            .map_or("/".into(), |file| file.filename.into_bytes().into());
        Ok(Some((Self(sftp), home)))
    }

    pub(super) async fn list(&self, folder: &RemotePath) -> Result<Vec<Entry>> {
        let handle = self.0.opendir(raw(folder)).await.map_err(explain)?.handle;
        let result = self.read_folder(&handle).await;
        let _ = self.0.close(handle).await;
        let mut entries = result?;

        let mut links = entries.iter_mut().filter(|entry| entry.link);
        let mut lookups = FuturesUnordered::new();
        loop {
            while lookups.len() < LOOKUPS
                && let Some(link) = links.next()
            {
                lookups.push(async move {
                    // A link that leads nowhere is an error, and stays what it is.
                    if let Ok(found) = self.0.stat(raw(&folder.join(&link.name))).await {
                        link.kind = kind(&found.attrs);
                        link.size = size(link.kind, &found.attrs);
                    }
                });
            }
            if lookups.next().await.is_none() {
                break;
            }
        }
        drop(lookups);
        Ok(entries)
    }

    async fn read_folder(&self, handle: &SftpHandle) -> Result<Vec<Entry>> {
        let mut entries = vec![];
        loop {
            let files = match self.0.readdir(handle.clone()).await {
                Ok(name) => name.files,
                Err(error) if is_end(&error) => return Ok(entries),
                Err(error) => return Err(explain(error)),
            };
            if files.is_empty() {
                return Ok(entries);
            }
            entries.extend(files.into_iter().filter_map(|file| {
                let kind = kind(&file.attrs);
                let entry = Entry {
                    size: size(kind, &file.attrs),
                    modified: file.attrs.modified().ok(),
                    link: file.attrs.file_type() == FileType::Symlink,
                    kind,
                    name: file.filename.into_bytes(),
                };
                is_name(&entry.name).then_some(entry)
            }));
        }
    }

    pub(super) async fn create_folder(&self, folder: &RemotePath) -> Result<()> {
        let attributes = FileAttributes::empty();
        let created = self.0.mkdir(raw(folder), attributes).await;
        created.map(drop).map_err(explain)
    }

    pub(super) async fn rename(&self, from: &RemotePath, to: &RemotePath) -> Result<()> {
        // OpenSSH refuses to replace a file, but not every server does.
        if self.0.lstat(raw(to)).await.is_ok() {
            return Err(failed("Something with that name is already there."));
        }
        let renamed = self.0.rename(raw(from), raw(to)).await;
        renamed.map(drop).map_err(explain)
    }

    pub(super) async fn delete(&self, item: &RemoteItem) -> Result<()> {
        if item.link || item.kind != Kind::Folder {
            return self
                .0
                .remove(raw(&item.path))
                .await
                .map(drop)
                .map_err(explain);
        }
        // A list instead of recursion, because a device decides how deep it goes. Each folder comes
        // before what is in it.
        let mut folders = vec![];
        let mut unread = vec![item.path.clone()];
        while let Some(folder) = unread.pop() {
            for entry in self.list(&folder).await? {
                let path = folder.join(&entry.name);
                if entry.kind == Kind::Folder && !entry.link {
                    unread.push(path);
                } else {
                    self.0.remove(raw(&path)).await.map_err(explain)?;
                }
            }
            folders.push(folder);
        }
        for folder in folders.iter().rev() {
            self.0.rmdir(raw(folder)).await.map_err(explain)?;
        }
        Ok(())
    }

    pub(super) async fn download(
        &self,
        from: &RemoteItem,
        to: &mut tokio::fs::File,
        copied: &(dyn Fn(u64) + Sync),
        cancel: &Cancel,
    ) -> Result<()> {
        let attributes = FileAttributes::empty();
        let opening = self.0.open(raw(&from.path), OpenFlags::READ, attributes);
        let handle = opening.await.map_err(explain)?.handle;
        let reading = self.read_file(&handle, from.size.unwrap_or(0), to, copied);
        let result = cancel.or(reading).await;
        let _ = self.0.close(handle).await;
        result
    }

    /// Reads to the end, whatever the size is. Files such as those in `/proc` say they are empty.
    async fn read_file(
        &self,
        handle: &SftpHandle,
        size: u64,
        to: &mut tokio::fs::File,
        copied: &(dyn Fn(u64) + Sync),
    ) -> Result<()> {
        let read = async |at: u64, length: u32| {
            let started = Instant::now();
            let data = match self.0.read(handle.clone(), at, length).await {
                Ok(data) => data.data,
                Err(error) if is_end(&error) => vec![],
                Err(error) => return Err(explain(error)),
            };
            Ok((data, started.elapsed()))
        };
        let mut pace = Pace::default();
        let mut piece = PIECE;
        let mut next = 0;
        let mut reads = FuturesOrdered::new();
        loop {
            while reads.len() < pace.at_once && (next < size || reads.is_empty()) {
                let (at, length) = (next, piece);
                reads.push_back(async move { (at, length, read(at, length).await) });
                next += u64::from(length);
            }
            let Some((at, length, result)) = reads.next().await else {
                return Ok(());
            };
            let (mut data, took) = result?;
            pace.answered(took);
            let mut got = 0;
            loop {
                if data.is_empty() {
                    return Ok(());
                }
                // More than asked for would overwrite what comes next.
                data.truncate((length - got) as usize);
                to.write_all(&data).await?;
                copied(data.len() as u64);
                got += data.len() as u32;
                if got == length {
                    break;
                }
                // Some servers send less at a time than they are asked for.
                piece = piece.min(got.max(1024));
                (data, _) = read(at + u64::from(got), length - got).await?;
            }
        }
    }

    pub(super) async fn upload(
        &self,
        from: &mut tokio::fs::File,
        to: &RemotePath,
        copied: &(dyn Fn(u64) + Sync),
        cancel: &Cancel,
    ) -> Result<()> {
        let flags = OpenFlags::WRITE | OpenFlags::CREATE | OpenFlags::TRUNCATE;
        let opening = self.0.open(raw(to), flags, FileAttributes::empty());
        let handle = opening.await.map_err(explain)?.handle;
        let result = cancel.or(self.write_file(from, &handle, copied)).await;
        // Some devices only notice here that the file didn't fit.
        let closed = self.0.close(handle).await.map(drop).map_err(explain);
        let result = result.and(closed);
        if result.is_err() {
            let _ = self.0.remove(raw(to)).await;
        }
        result
    }

    async fn write_file(
        &self,
        from: &mut tokio::fs::File,
        handle: &SftpHandle,
        copied: &(dyn Fn(u64) + Sync),
    ) -> Result<()> {
        type Answer<'a> = Pin<Box<dyn Future<Output = Result<(u64, Duration)>> + Send + 'a>>;
        let mut pace = Pace::default();
        let mut at = 0;
        let mut at_end = false;
        let mut answers: FuturesOrdered<Answer> = FuturesOrdered::new();
        loop {
            while !at_end && answers.len() < pace.at_once {
                let mut data = Vec::with_capacity(PIECE as usize);
                while data.len() < PIECE as usize
                    && (&mut *from)
                        .take((PIECE as usize - data.len()) as u64)
                        .read_buf(&mut data)
                        .await?
                        > 0
                {}
                let length = data.len() as u64;
                at_end = length < u64::from(PIECE);
                if length > 0 {
                    let started = Instant::now();
                    let answer = self.0.write_nowait(handle, at, &data).map_err(explain)?;
                    at += length;
                    answers.push_back(Box::pin(async move {
                        answer.await.map_err(explain)?;
                        Ok((length, started.elapsed()))
                    }));
                }
            }
            let Some((length, took)) = answers.try_next().await? else {
                return Ok(());
            };
            pace.answered(took);
            copied(length);
        }
    }
}

/// How many pieces are on their way at once. More make a far device faster, but too many only wait
/// in a queue somewhere on the way, and keys would wait behind them.
struct Pace {
    at_once: usize,
    /// The quickest answer since `since`, and the one of the time before. It is forgotten after a
    /// while, because the way to the device can change.
    quickest: Duration,
    quickest_before: Duration,
    since: Instant,
    /// Answers since the last change. A change takes a whole round to show.
    answers: usize,
}

impl Default for Pace {
    fn default() -> Self {
        Self {
            at_once: 4,
            quickest: Duration::MAX,
            quickest_before: Duration::MAX,
            since: Instant::now(),
            answers: 0,
        }
    }
}

impl Pace {
    /// The longest queue that we cause. Nobody notices this much when typing.
    const QUEUE: Duration = Duration::from_millis(50);
    const MOST: usize = 64;
    const FORGET: Duration = Duration::from_secs(30);

    fn answered(&mut self, took: Duration) {
        if self.since.elapsed() > Self::FORGET {
            self.quickest_before = std::mem::replace(&mut self.quickest, Duration::MAX);
            self.since = Instant::now();
        }
        self.quickest = self.quickest.min(took);
        self.answers += 1;
        let quickest = self.quickest.min(self.quickest_before);
        if took <= quickest + Self::QUEUE {
            // Doubles in every round until there is a queue.
            self.at_once = (self.at_once + 1).min(Self::MOST);
        } else if self.answers >= self.at_once {
            self.at_once = (self.at_once * 2 / 3).max(1);
            self.answers = 0;
        }
    }
}

fn raw(path: &RemotePath) -> SftpString {
    path.as_bytes().into()
}

fn kind(attributes: &FileAttributes) -> Kind {
    match attributes.file_type() {
        FileType::Dir => Kind::Folder,
        FileType::File => Kind::File,
        // Without a type, trying to read it is the only way to know.
        _ if attributes.permissions.is_none() => Kind::File,
        _ => Kind::Other,
    }
}

fn size(kind: Kind, attributes: &FileAttributes) -> Option<u64> {
    attributes.size.filter(|_| kind == Kind::File)
}

fn is_end(error: &Error) -> bool {
    matches!(error, Error::Status(status) if status.status_code == StatusCode::Eof)
}

fn explain(error: Error) -> FileError {
    let status = match error {
        Error::Status(status) => status,
        Error::Timeout => return failed("The device did not answer in time."),
        // Its channel has ended, and there is no way to get it back.
        _ => return FileError::Lost,
    };
    match status.status_code {
        StatusCode::NoSuchFile => failed("There is no such file or folder."),
        StatusCode::PermissionDenied => failed("The device doesn't allow it."),
        StatusCode::OpUnsupported => failed("The device can't do this."),
        // OpenSSH says only this for most things, such as a full disk.
        _ if status.error_message == "Failure" => device_says(b""),
        _ => device_says(status.error_message.as_bytes()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_pace_follows_the_queue() {
        let ms = Duration::from_millis;
        let mut pace = Pace::default();
        // A far device without a queue gets as much as it can take.
        for _ in 0..100 {
            pace.answered(ms(200));
        }
        assert_eq!(pace.at_once, Pace::MOST);
        // A line that takes 10 ms for each piece.
        let mut pace = Pace::default();
        let mut most = 0;
        for answer in 0..1000 {
            pace.answered(ms(20 + 10 * pace.at_once as u64));
            if answer > 100 {
                most = most.max(pace.at_once);
            }
        }
        assert!((2..=10).contains(&most), "{most}");
    }
}
