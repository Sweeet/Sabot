//! Copying with `scp`, and shell commands for the rest, for devices without SFTP.
//!
//! The protocol has no official description. It is what OpenSSH's `scp -O` speaks with `scp -t`
//! and `scp -f` on the other side.

use std::sync::Arc;
use std::time::Duration;

use russh::client::{Handle, Msg};
use russh::{ChannelMsg, ChannelReadHalf, ChannelWriteHalf};
use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
use tokio::time::timeout;

use super::path::quoted;
use super::{
    Cancel, Client, Entry, FileError, Kind, RemoteItem, RemotePath, Result, device_says, failed,
    listing,
};

/// For the next sign of life. Devices can take long to check or store a file.
const SILENCE: Duration = Duration::from_secs(120);
/// For a command at the start that the device may not know.
const PROBE_TIMEOUT: Duration = Duration::from_secs(15);
/// More than this isn't a folder listing.
const MAX_OUTPUT: usize = 32 * 1024 * 1024;
/// An answer of `scp` is one line.
const MAX_LINE: usize = 8 * 1024;
const PIECE: usize = 32 * 1024;

pub(super) struct Scp {
    handle: Arc<Handle<Client>>,
    /// Where the user starts, if the device has a shell with the usual commands.
    home: Option<RemotePath>,
}

impl Scp {
    pub(super) async fn open(handle: Arc<Handle<Client>>) -> Result<Self> {
        let mut scp = Self { handle, home: None };
        scp.home = match timeout(PROBE_TIMEOUT, scp.find_home()).await {
            Ok(Err(FileError::Unsupported)) => return Err(FileError::Unsupported),
            Ok(Ok(home)) => home,
            _ => None,
        };
        Ok(scp)
    }

    pub(super) fn home(&self) -> Option<&RemotePath> {
        self.home.as_ref()
    }

    /// Network devices have other commands, and then there is none.
    async fn find_home(&self) -> Result<Option<RemotePath>> {
        let printed = self.output(b"pwd".into()).await?.printed;
        let home = printed.trim_ascii();
        if !home.starts_with(b"/") || home.contains(&b'\n') {
            return Ok(None);
        }
        let home = RemotePath::from(home.to_vec());
        let listed = self.output(list_command(&home, "-la")).await?;
        Ok(listing::is_listing(&listed.printed).then_some(home))
    }

    pub(super) async fn list(&self, folder: &RemotePath) -> Result<Vec<Entry>> {
        if self.home.is_none() {
            return Err(failed("This device can't list its files."));
        }
        let listed = self.output(list_command(folder, "-la")).await?;
        let mut entries = listing::parse(&listed.printed);
        // One unreadable file is an error too, so this only counts when there is nothing at all.
        if entries.is_empty() && !listing::is_listing(&listed.printed) {
            return Err(listed.error());
        }
        if entries.iter().any(|entry| entry.link) {
            let followed = self.output(list_command(folder, "-laL")).await?;
            let followed = listing::parse(&followed.printed);
            for link in entries.iter_mut().filter(|entry| entry.link) {
                let target = followed.iter().find(|entry| entry.name == link.name);
                if let Some(target) = target.filter(|target| !target.link) {
                    (link.kind, link.size) = (target.kind, target.size);
                }
            }
        }
        Ok(entries)
    }

    pub(super) async fn create_folder(&self, folder: &RemotePath) -> Result<()> {
        self.command("mkdir", &[folder]).await
    }

    pub(super) async fn rename(&self, from: &RemotePath, to: &RemotePath) -> Result<()> {
        // `mv` replaces files, and moves into a folder.
        let folder = to.parent().unwrap_or_default();
        let there = self.list(&folder).await?;
        if there.iter().any(|entry| entry.name == to.name()) {
            return Err(failed("Something with that name is already there."));
        }
        self.command("mv", &[from, to]).await
    }

    pub(super) async fn delete(&self, item: &RemoteItem) -> Result<()> {
        let is_folder = item.kind == Kind::Folder && !item.link;
        let command = if is_folder { "rm -rf" } else { "rm -f" };
        self.command(command, &[&item.path]).await
    }

    async fn command(&self, command: &str, paths: &[&RemotePath]) -> Result<()> {
        if self.home.is_none() {
            return Err(failed("This device can only copy files."));
        }
        let mut line = command.as_bytes().to_vec();
        for path in paths {
            line.push(b' ');
            line.extend(quoted(path));
        }
        let output = self.output(line).await?;
        match output.code {
            Some(0) => Ok(()),
            _ => Err(output.error()),
        }
    }

    async fn output(&self, command: Vec<u8>) -> Result<Output> {
        let mut running = Running::start(&self.handle, command).await?;
        // Some commands would wait for it.
        let _ = running.writer.eof().await;
        let mut printed = vec![];
        while running.receive().await? {
            printed.append(&mut running.received);
            if printed.len() > MAX_OUTPUT {
                return Err(failed("The folder has too many files."));
            }
        }
        Ok(Output {
            printed,
            errors: std::mem::take(&mut running.errors),
            code: running.code,
        })
    }

    pub(super) async fn download(
        &self,
        from: &RemotePath,
        to: &mut tokio::fs::File,
        copied: &(dyn Fn(u64) + Sync),
        cancel: &Cancel,
    ) -> Result<()> {
        let mut running = self.scp("-f", from).await?;
        cancel.or(running.receive_file(to, copied)).await
    }

    pub(super) async fn upload(
        &self,
        from: &mut tokio::fs::File,
        to: &RemotePath,
        copied: &(dyn Fn(u64) + Sync),
        cancel: &Cancel,
    ) -> Result<()> {
        let mut running = self.scp("-t", to).await?;
        let mut started = false;
        let sending = running.send_file(from, to.name(), copied, &mut started);
        let result = cancel.or(sending).await;
        // Before that, the file is the one that was there before.
        if result.is_err() && started && self.home.is_some() {
            running.end().await;
            let _ = self.command("rm -f", &[to]).await;
        }
        result
    }

    async fn scp(&self, direction: &str, path: &RemotePath) -> Result<Running> {
        let mut command = format!("scp {direction} ").into_bytes();
        command.extend(quoted(path));
        Running::start(&self.handle, command).await
    }
}

/// In English, and with a slash, so that a link to a folder shows what is in the folder.
fn list_command(folder: &RemotePath, options: &str) -> Vec<u8> {
    let mut command = format!("env LC_ALL=C ls {options} ").into_bytes();
    command.extend(quoted(&folder.join("")));
    command
}

struct Output {
    printed: Vec<u8>,
    errors: Vec<u8>,
    code: Option<u32>,
}

impl Output {
    fn error(&self) -> FileError {
        let words = if self.errors.trim_ascii().is_empty() {
            &self.printed
        } else {
            &self.errors
        };
        let mut lines = words.split(|&byte| byte == b'\n');
        device_says(lines.next().unwrap_or_default())
    }
}

/// A command on the device.
struct Running {
    reader: ChannelReadHalf,
    writer: Arc<ChannelWriteHalf<Msg>>,
    /// What it printed and nobody has looked at yet.
    received: Vec<u8>,
    errors: Vec<u8>,
    code: Option<u32>,
    closed: bool,
}

impl Drop for Running {
    fn drop(&mut self) {
        // Otherwise a cancelled copy would go on, and devices allow few channels.
        if !self.closed
            && let Ok(runtime) = tokio::runtime::Handle::try_current()
        {
            let writer = self.writer.clone();
            runtime.spawn(async move { writer.close().await });
        }
    }
}

impl Running {
    async fn start(handle: &Handle<Client>, command: Vec<u8>) -> Result<Self> {
        let opening = timeout(SILENCE, handle.channel_open_session());
        let Ok(Ok(channel)) = opening.await else {
            return Err(FileError::Unsupported);
        };
        let lost = |_| FileError::Lost;
        channel.exec(true, command).await.map_err(lost)?;
        let (reader, writer) = channel.split();
        let mut running = Self {
            reader,
            writer: Arc::new(writer),
            received: vec![],
            errors: vec![],
            code: None,
            closed: false,
        };
        loop {
            match timeout(SILENCE, running.reader.wait()).await {
                Ok(Some(ChannelMsg::Success)) => break,
                Ok(Some(ChannelMsg::WindowAdjusted { .. })) => {}
                // Some devices start without confirming it.
                Ok(Some(message @ (ChannelMsg::Data { .. } | ChannelMsg::ExtendedData { .. }))) => {
                    running.take(message);
                    break;
                }
                _ => return Err(FileError::Unsupported),
            }
        }
        Ok(running)
    }

    /// Returns `false` for a message that ends it.
    fn take(&mut self, message: ChannelMsg) -> bool {
        match message {
            ChannelMsg::Data { data } => self.received.extend_from_slice(&data),
            ChannelMsg::ExtendedData { data, .. } if self.errors.len() < MAX_LINE => {
                self.errors.extend_from_slice(&data);
            }
            ChannelMsg::ExitStatus { exit_status } => self.code = Some(exit_status),
            ChannelMsg::Close => self.closed = true,
            _ => {}
        }
        !self.closed
    }

    /// Waits for anything from the device. Returns `false` at the end.
    async fn receive(&mut self) -> Result<bool> {
        match timeout(SILENCE, self.reader.wait()).await {
            Ok(Some(message)) => Ok(self.take(message)),
            // A command that ends says so first.
            Ok(None) => Err(FileError::Lost),
            Err(_) => Err(failed("The device did not answer in time.")),
        }
    }

    async fn receive_some(&mut self) -> Result<()> {
        while self.received.is_empty() {
            if !self.receive().await? {
                return Err(self.ended());
            }
        }
        Ok(())
    }

    /// Why it ended before it was done.
    fn ended(&self) -> FileError {
        if self.errors.trim_ascii().is_empty() {
            return failed("The device ended the copy early.");
        }
        let mut lines = self.errors.split(|&byte| byte == b'\n');
        device_says(lines.next().unwrap_or_default())
    }

    async fn byte(&mut self) -> Result<u8> {
        self.receive_some().await?;
        Ok(self.received.remove(0))
    }

    async fn line(&mut self) -> Result<Vec<u8>> {
        loop {
            if let Some(end) = self.received.iter().position(|&byte| byte == b'\n') {
                let mut line: Vec<u8> = self.received.drain(..=end).collect();
                line.pop();
                return Ok(line);
            }
            if self.received.len() > MAX_LINE {
                return Err(failed("The device's answer makes no sense."));
            }
            if !self.receive().await? {
                // What it said may have had no line break.
                let line = std::mem::take(&mut self.received);
                return if line.is_empty() {
                    Err(self.ended())
                } else {
                    Ok(line)
                };
            }
        }
    }

    async fn send(&self, bytes: Vec<u8>) -> Result<()> {
        let sending = self.writer.data_bytes(bytes);
        sending.await.map_err(|_| FileError::Lost)
    }

    /// Waits for a yes.
    async fn confirmed(&mut self) -> Result<()> {
        match self.byte().await? {
            0 => Ok(()),
            1 | 2 => Err(refusal(&self.line().await?)),
            first => {
                let mut words = vec![first];
                words.extend(self.line().await.unwrap_or_default());
                Err(refusal(&words))
            }
        }
    }

    async fn receive_file(
        &mut self,
        to: &mut tokio::fs::File,
        copied: &(dyn Fn(u64) + Sync),
    ) -> Result<()> {
        self.send(vec![0]).await?;
        let size = loop {
            let line = self.line().await?;
            match line.first() {
                // Its name is the one we asked for, whatever it says.
                Some(b'C') => break size_in(&line).ok_or_else(|| refusal(&line))?,
                // Times.
                Some(b'T') => self.send(vec![0]).await?,
                Some(1 | 2) => return Err(refusal(&line[1..])),
                _ => return Err(refusal(&line)),
            }
        };
        self.send(vec![0]).await?;
        let mut left = size;
        while left > 0 {
            self.receive_some().await?;
            let length = self
                .received
                .len()
                .min(usize::try_from(left).unwrap_or(usize::MAX));
            to.write_all(&self.received[..length]).await?;
            self.received.drain(..length);
            copied(length as u64);
            left -= length as u64;
        }
        // The device couldn't read all of it if this isn't a yes.
        self.confirmed().await?;
        // It may already be gone.
        let _ = self.send(vec![0]).await;
        Ok(())
    }

    /// Sets `started` once the device may have changed the file.
    async fn send_file(
        &mut self,
        from: &mut tokio::fs::File,
        name: &[u8],
        copied: &(dyn Fn(u64) + Sync),
        started: &mut bool,
    ) -> Result<()> {
        let size = from.metadata().await?.len();
        self.confirmed().await?;
        let mut line = format!("C0644 {size} ").into_bytes();
        // A line break would end the line. The device uses the path it was given anyway.
        line.extend(
            name.iter()
                .map(|&byte| if byte == b'\n' { b'_' } else { byte }),
        );
        line.push(b'\n');
        *started = true;
        self.send(line).await?;
        self.confirmed().await?;
        let mut left = size;
        while left > 0 {
            let most = left.min(PIECE as u64);
            let mut piece = Vec::with_capacity(PIECE);
            if (&mut *from).take(most).read_buf(&mut piece).await? == 0 {
                return Err(failed("The file got shorter while it was copied."));
            }
            let length = piece.len() as u64;
            // A device that stops reading has usually said why.
            tokio::select! {
                sent = self.writer.data_bytes(piece) => sent.map_err(|_| FileError::Lost)?,
                why = refused(&mut self.reader, &mut self.errors) => return Err(why),
            }
            copied(length);
            left -= length;
        }
        self.send(vec![0]).await?;
        self.confirmed().await?;
        let _ = self.writer.eof().await;
        // A device that is still storing it may not take another command.
        while matches!(self.receive().await, Ok(true)) {}
        Ok(())
    }

    /// Ends the command and waits until it is gone.
    async fn end(&mut self) {
        if !std::mem::replace(&mut self.closed, true) {
            let _ = self.writer.close().await;
        }
        let gone = async { while self.reader.wait().await.is_some() {} };
        let _ = timeout(Duration::from_secs(5), gone).await;
    }
}

/// Waits for the device to say anything while a file is sent, which it only does when it gives up.
async fn refused(reader: &mut ChannelReadHalf, errors: &mut Vec<u8>) -> FileError {
    loop {
        match reader.wait().await {
            Some(ChannelMsg::Data { data }) => return refusal(&data),
            Some(ChannelMsg::ExtendedData { data, .. }) if errors.len() < MAX_LINE => {
                errors.extend_from_slice(&data);
            }
            None => return FileError::Lost,
            Some(ChannelMsg::Close) if errors.trim_ascii().is_empty() => {
                return failed("The device ended the copy early.");
            }
            Some(ChannelMsg::Close) => return device_says(errors),
            Some(_) => {}
        }
    }
}

fn refusal(words: &[u8]) -> FileError {
    let words = words.trim_ascii();
    device_says(words.strip_prefix(b"scp: ").unwrap_or(words))
}

/// From a line such as `C0644 1234 name`.
fn size_in(line: &[u8]) -> Option<u64> {
    let size = line.split(|&byte| byte == b' ').nth(1)?;
    std::str::from_utf8(size).ok()?.parse().ok()
}
