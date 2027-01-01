//! The files of the SSH server that plays a device.

#![allow(dead_code)] // Each test file uses a different part.

use std::collections::HashMap;
use std::fs::{self, File, OpenOptions, ReadDir};
use std::io::{ErrorKind, Read as _, Seek as _, SeekFrom, Write as _};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use russh::server::Msg;
use russh::{Channel, ChannelStream};
use russh_sftp::protocol::{
    self as sftp, Attrs, Data, FileAttributes, Handle, Name, OpenFlags, SftpHandle, SftpString,
    Status, StatusCode,
};
use tokio::io::{AsyncBufReadExt as _, AsyncReadExt as _, AsyncWriteExt as _, BufReader};

#[derive(Clone, Debug, Default)]
pub enum FileSupport {
    /// Refuses everything.
    #[default]
    None,
    Sftp(SftpFolder),
    /// Runs commands with `sh` in this folder, which is also the home folder.
    Commands(PathBuf),
    /// Knows `scp` for single files and no other command.
    OnlyScp(Flash),
}

/// What a device holds in its memory, by path.
pub type Flash = Arc<Mutex<HashMap<String, Vec<u8>>>>;

#[derive(Clone, Debug, Default)]
pub struct SftpFolder {
    /// The device's `/`.
    pub folder: PathBuf,
    /// The most bytes that it sends at a time, if it isn't what it is asked for.
    pub most: Option<usize>,
    /// How long it takes to store a piece.
    pub delay: Duration,
}

#[cfg(windows)]
pub async fn run_command(_: Channel<Msg>, _: PathBuf, _: Vec<u8>) {
    unreachable!("Windows has no sh");
}

#[cfg(unix)]
pub async fn run_command(channel: Channel<Msg>, folder: PathBuf, command: Vec<u8>) {
    let child = tokio::process::Command::new("sh")
        .arg("-c")
        .arg(<std::ffi::OsStr as std::os::unix::ffi::OsStrExt>::from_bytes(&command))
        .current_dir(&folder)
        .env("HOME", &folder)
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .kill_on_drop(true)
        .spawn();
    let mut child = child.unwrap();
    let (mut reader, writer) = channel.split();
    let (mut output, mut errors) = (writer.make_writer(), writer.make_writer_ext(Some(1)));
    let (mut stdin, mut stdout, mut stderr) = (
        child.stdin.take().unwrap(),
        child.stdout.take().unwrap(),
        child.stderr.take().unwrap(),
    );
    let sending = tokio::spawn(async move {
        let _ = tokio::io::copy(&mut reader.make_reader(), &mut stdin).await;
    });
    let _ = tokio::join!(
        tokio::io::copy(&mut stdout, &mut output),
        tokio::io::copy(&mut stderr, &mut errors),
    );
    let code = child.wait().await.unwrap().code().unwrap_or(1);
    sending.abort();
    let _ = writer.exit_status(code as u32).await;
    let _ = writer.eof().await;
    let _ = writer.close().await;
}

/// Plays a network device with `scp` and a command line of its own.
pub async fn run_only_scp(channel: Channel<Msg>, flash: Flash, command: Vec<u8>) {
    let mut stream = BufReader::new(channel.into_stream());
    let command = String::from_utf8(command).unwrap();
    let words: Vec<&str> = command.split(' ').collect();
    match words[..] {
        ["scp", "-f", path] => send(&mut stream, &flash, path).await,
        ["scp", "-t", path] => receive(&mut stream, &flash, path).await,
        _ => {
            let why = b"% Invalid input detected at '^' marker.\r\n";
            let _ = stream.write_all(why).await;
        }
    }
    let _ = stream.shutdown().await;
}

type Stream = BufReader<ChannelStream<Msg>>;

async fn send(stream: &mut Stream, flash: &Flash, path: &str) {
    let file = flash.lock().unwrap().get(path).cloned();
    let Some(file) = file else {
        let _ = stream
            .write_all(b"\x01%Error opening it (No such file)\n")
            .await;
        return;
    };
    assert_eq!(stream.read_u8().await.unwrap(), 0);
    let line = format!("C0644 {} ../../evil\n", file.len());
    stream.write_all(line.as_bytes()).await.unwrap();
    assert_eq!(stream.read_u8().await.unwrap(), 0);
    stream.write_all(&file).await.unwrap();
    stream.write_all(&[0]).await.unwrap();
    assert_eq!(stream.read_u8().await.unwrap(), 0);
}

async fn receive(stream: &mut Stream, flash: &Flash, path: &str) {
    stream.write_all(&[0]).await.unwrap();
    let mut line = String::new();
    stream.read_line(&mut line).await.unwrap();
    let size = line.split(' ').nth(1).unwrap().parse().unwrap();
    if size > 1_000_000 {
        let _ = stream.write_all(b"\x02Not enough space\n").await;
        return;
    }
    stream.write_all(&[0]).await.unwrap();
    let mut file = vec![0; size];
    stream.read_exact(&mut file).await.unwrap();
    assert_eq!(stream.read_u8().await.unwrap(), 0);
    flash.lock().unwrap().insert(path.into(), file);
    stream.write_all(&[0]).await.unwrap();
}

pub async fn run_sftp(channel: Channel<Msg>, files: SftpFolder) {
    let server = SftpServer {
        files,
        open: HashMap::new(),
        next: 0,
    };
    russh_sftp::server::run(channel.into_stream(), server).await;
}

enum Open {
    File(File),
    Folder(ReadDir),
}

struct SftpServer {
    files: SftpFolder,
    open: HashMap<Vec<u8>, Open>,
    next: u32,
}

impl SftpServer {
    fn local(&self, path: &SftpString) -> PathBuf {
        let path = path.to_str().unwrap();
        assert!(!path.split('/').any(|part| part == ".."), "{path}");
        self.files.folder.join(path.trim_start_matches('/'))
    }

    fn keep(&mut self, id: u32, open: Open) -> Handle {
        self.next += 1;
        let handle = self.next.to_string().into_bytes();
        self.open.insert(handle.clone(), open);
        Handle {
            id,
            handle: SftpHandle::from(&handle),
        }
    }

    fn file(&mut self, handle: &SftpHandle) -> Result<&mut File, StatusCode> {
        match self.open.get_mut(handle.as_bytes()) {
            Some(Open::File(file)) => Ok(file),
            _ => Err(StatusCode::Failure),
        }
    }
}

fn code(error: std::io::Error) -> StatusCode {
    match error.kind() {
        ErrorKind::NotFound => StatusCode::NoSuchFile,
        ErrorKind::PermissionDenied => StatusCode::PermissionDenied,
        _ => StatusCode::Failure,
    }
}

fn done(id: u32) -> Status {
    Status {
        id,
        status_code: StatusCode::Ok,
        error_message: "Ok".into(),
        language_tag: "en-US".into(),
    }
}

fn about(path: &Path, follow: bool) -> Result<FileAttributes, StatusCode> {
    let about = if follow {
        fs::metadata(path)
    } else {
        fs::symlink_metadata(path)
    };
    Ok(FileAttributes::from(&about.map_err(code)?))
}

impl russh_sftp::server::Handler for SftpServer {
    type Error = StatusCode;

    fn unimplemented(&self) -> StatusCode {
        StatusCode::OpUnsupported
    }

    async fn open(
        &mut self,
        id: u32,
        path: SftpString,
        flags: OpenFlags,
        _: FileAttributes,
    ) -> Result<Handle, StatusCode> {
        let options = OpenOptions::from(flags);
        let file = options.open(self.local(&path)).map_err(code)?;
        Ok(self.keep(id, Open::File(file)))
    }

    async fn close(&mut self, id: u32, handle: SftpHandle) -> Result<Status, StatusCode> {
        self.open.remove(handle.as_bytes());
        Ok(done(id))
    }

    async fn read(
        &mut self,
        id: u32,
        handle: SftpHandle,
        offset: u64,
        length: u32,
    ) -> Result<Data, StatusCode> {
        let most = self.files.most.unwrap_or(usize::MAX);
        let file = self.file(&handle)?;
        file.seek(SeekFrom::Start(offset)).map_err(code)?;
        let mut data = vec![0; most.min(length as usize)];
        let got = file.read(&mut data).map_err(code)?;
        if got == 0 {
            return Err(StatusCode::Eof);
        }
        data.truncate(got);
        Ok(Data { id, data })
    }

    async fn write(
        &mut self,
        id: u32,
        handle: SftpHandle,
        offset: u64,
        data: Vec<u8>,
    ) -> Result<Status, StatusCode> {
        tokio::time::sleep(self.files.delay).await;
        let file = self.file(&handle)?;
        file.seek(SeekFrom::Start(offset)).map_err(code)?;
        file.write_all(&data).map_err(code)?;
        Ok(done(id))
    }

    async fn lstat(&mut self, id: u32, path: SftpString) -> Result<Attrs, StatusCode> {
        let attrs = about(&self.local(&path), false)?;
        Ok(Attrs { id, attrs })
    }

    async fn stat(&mut self, id: u32, path: SftpString) -> Result<Attrs, StatusCode> {
        let attrs = about(&self.local(&path), true)?;
        Ok(Attrs { id, attrs })
    }

    async fn opendir(&mut self, id: u32, path: SftpString) -> Result<Handle, StatusCode> {
        let folder = fs::read_dir(self.local(&path)).map_err(code)?;
        Ok(self.keep(id, Open::Folder(folder)))
    }

    /// Two at a time, and the names that every folder has.
    async fn readdir(&mut self, id: u32, handle: SftpHandle) -> Result<Name, StatusCode> {
        let Some(Open::Folder(folder)) = self.open.get_mut(handle.as_bytes()) else {
            return Err(StatusCode::Failure);
        };
        let mut files = vec![];
        for entry in folder.take(2) {
            let entry = entry.map_err(code)?;
            let name = entry.file_name().into_string().unwrap();
            let attrs = about(&entry.path(), false)?;
            files.push(sftp::File::new(name.into_bytes(), attrs));
        }
        if files.is_empty() {
            return Err(StatusCode::Eof);
        }
        for name in [".", "..", "../evil"] {
            files.push(sftp::File::new(name, FileAttributes::dummy()));
        }
        Ok(Name { id, files })
    }

    async fn remove(&mut self, id: u32, path: SftpString) -> Result<Status, StatusCode> {
        fs::remove_file(self.local(&path)).map_err(code)?;
        Ok(done(id))
    }

    async fn mkdir(
        &mut self,
        id: u32,
        path: SftpString,
        _: FileAttributes,
    ) -> Result<Status, StatusCode> {
        fs::create_dir(self.local(&path)).map_err(code)?;
        Ok(done(id))
    }

    async fn rmdir(&mut self, id: u32, path: SftpString) -> Result<Status, StatusCode> {
        fs::remove_dir(self.local(&path)).map_err(code)?;
        Ok(done(id))
    }

    async fn realpath(&mut self, id: u32, _: SftpString) -> Result<Name, StatusCode> {
        let files = vec![sftp::File::dummy("/home")];
        Ok(Name { id, files })
    }

    async fn rename(
        &mut self,
        id: u32,
        from: SftpString,
        to: SftpString,
    ) -> Result<Status, StatusCode> {
        fs::rename(self.local(&from), self.local(&to)).map_err(code)?;
        Ok(done(id))
    }
}
