//! Files on a device over SSH, through the command API like the window does.

mod common;
#[path = "common/file_server.rs"]
mod file_server;
#[path = "common/ssh_server.rs"]
mod ssh_server;

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use common::*;
use engine::{
    Access, Entry, Existing, FileError, Files, Kind, KnownHosts, RemoteItem, RemotePath, Session,
    Ssh, SshSettings, Status, Summary, TerminalName, Transfer, TransferState, create_terminal,
};
use file_server::*;
use ssh_server::*;
use tempfile::TempDir;

/// A device and this computer, each with a folder.
struct Setup {
    device: TempDir,
    computer: TempDir,
    session: Session,
    files: Arc<Files>,
    running: Running,
}

impl Setup {
    async fn new(support: impl FnOnce(&Path) -> FileSupport) -> Self {
        Self::with(support, false).await
    }

    async fn with(support: impl FnOnce(&Path) -> FileSupport, files_only: bool) -> Self {
        let (device, computer) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        fs::create_dir(device.path().join("home")).unwrap();
        fs::create_dir(computer.path().join("files")).unwrap();
        let server = Device {
            no_login: true,
            files: support(device.path()),
            ..Device::default()
        };
        let key = server.keys[0].public_key().to_openssh().unwrap();
        let running = server.start().await;
        let port = running.address.port();
        let ours = computer.path().join("known_hosts");
        fs::write(&ours, format!("[127.0.0.1]:{port} {key}\n")).unwrap();
        let ssh = Ssh {
            address: format!("{USER}@{}", running.address).parse().unwrap(),
            known_hosts: KnownHosts {
                ours,
                openssh: None,
            },
            settings: SshSettings::default(),
            agents: vec![],
            terminal: TerminalName::default(),
            files_only,
            jump: None,
        };
        let session = Session::open(ssh, SIZE, create_terminal).unwrap();
        let mut changes = session.changes();
        let files = within_limit("files", async {
            loop {
                if let Some(files) = session.files() {
                    return files;
                }
                assert!(changes.changed().await);
            }
        });
        Self {
            files: files.await,
            device,
            computer,
            session,
            running,
        }
    }

    async fn sftp() -> Self {
        Self::new(|folder| FileSupport::Sftp(sftp_folder(folder))).await
    }

    /// A path in the device's home folder.
    fn there(&self, path: &str) -> PathBuf {
        self.device.path().join("home").join(path)
    }

    fn here(&self, path: &str) -> PathBuf {
        self.computer.path().join("files").join(path)
    }

    async fn list(&self, folder: &RemotePath) -> Vec<Entry> {
        let mut entries = within_limit("a folder", self.files.list(folder.clone()))
            .await
            .unwrap();
        entries.sort_by(|a, b| a.name.cmp(&b.name));
        entries
    }

    async fn item(&self, folder: &RemotePath, name: &str) -> RemoteItem {
        let entries = self.list(folder).await;
        let entry = entries.iter().find(|entry| entry.name == name.as_bytes());
        RemoteItem::new(folder, entry.unwrap())
    }
}

fn sftp_folder(folder: &Path) -> SftpFolder {
    SftpFolder {
        folder: folder.into(),
        ..SftpFolder::default()
    }
}

async fn wait_for(transfer: &Transfer, is: impl Fn(&TransferState) -> bool) -> Arc<TransferState> {
    let mut transfer = transfer.clone();
    within_limit("a transfer", async {
        loop {
            let state = transfer.state();
            if is(&state) {
                return state;
            }
            assert!(!state.has_ended(), "{state:?}");
            transfer.changed().await;
        }
    })
    .await
}

async fn finish(transfer: &Transfer) -> Summary {
    match &*wait_for(transfer, TransferState::has_ended).await {
        TransferState::Finished(summary) => summary.clone(),
        state => panic!("{state:?}"),
    }
}

/// Differs in every piece, so that pieces in the wrong place are noticed.
fn big(bytes: usize) -> Vec<u8> {
    (0..bytes.div_ceil(4) as u32)
        .flat_map(u32::to_le_bytes)
        .take(bytes)
        .collect()
}

fn names(folder: &Path) -> Vec<String> {
    let entries = fs::read_dir(folder).unwrap();
    let mut names: Vec<_> = entries
        .map(|entry| entry.unwrap().file_name().into_string().unwrap())
        .collect();
    names.sort();
    names
}

fn failure<T: std::fmt::Debug>(result: Result<T, FileError>) -> String {
    match result.unwrap_err() {
        FileError::Failed(why) => why,
        other => panic!("{other:?}"),
    }
}

/// What every device that can list its files has to get right.
async fn browse_and_copy(setup: Setup) {
    let Access::Browse { home, .. } = setup.files.open().await.unwrap() else {
        panic!("can't browse");
    };
    assert!(setup.list(&home).await.is_empty());

    // Names that a shell would trip over.
    let odd = if cfg!(windows) {
        "it's $(a) & b"
    } else {
        "it's $(a) \"& *b"
    };
    let content = big(700_001);
    fs::create_dir_all(setup.here("tree/inner/empty")).unwrap();
    fs::write(setup.here("tree/big"), &content).unwrap();
    fs::write(setup.here("tree/inner").join(odd), "odd").unwrap();
    fs::write(setup.here("tree/inner/nothing"), "").unwrap();
    fs::write(setup.here(" one"), "one").unwrap();
    let upload = || {
        let items = vec![setup.here("tree"), setup.here(" one")];
        setup.files.upload(items, home.clone())
    };
    let transfer = upload();
    let summary = finish(&transfer).await;
    assert_eq!((summary.copied, summary.failed), (4, vec![]));
    assert_eq!(transfer.copied(), 700_007);
    assert_eq!(fs::read(setup.there("tree/big")).unwrap(), content);
    assert_eq!(names(&setup.there("tree/inner")), ["empty", odd, "nothing"]);

    let entries = setup.list(&home).await;
    let found: Vec<_> = (entries.iter())
        .map(|entry| (&entry.name[..], entry.kind, entry.size))
        .collect();
    assert_eq!(
        found,
        [
            (&b" one"[..], Kind::File, Some(3)),
            (b"tree", Kind::Folder, None),
        ]
    );

    // Once more: it asks, and both answers do what they say.
    fs::write(setup.here(" one"), "changed").unwrap();
    for (answer, copied, now) in [
        (Existing::Skip, 0, "one"),
        (Existing::Replace, 4, "changed"),
    ] {
        let transfer = upload();
        let asking = wait_for(&transfer, |state| {
            matches!(state, TransferState::Asking { .. })
        });
        let TransferState::Asking {
            existing, files, ..
        } = *asking.await
        else {
            unreachable!()
        };
        assert_eq!((existing, files), (4, 4));
        transfer.answer(answer);
        assert_eq!(finish(&transfer).await.copied, copied);
        assert_eq!(fs::read_to_string(setup.there(" one")).unwrap(), now);
    }

    // And back, into a folder that isn't there yet.
    let tree = setup.item(&home, "tree").await;
    let back = setup.here("back");
    let summary = finish(&setup.files.download(vec![tree.clone()], back.clone())).await;
    assert_eq!((summary.copied, summary.failed), (3, vec![]));
    assert_eq!(summary.first, Some(back.join("tree")));
    assert_eq!(fs::read(back.join("tree/big")).unwrap(), content);
    assert_eq!(
        names(&back.join("tree/inner")),
        names(&setup.there("tree/inner"))
    );

    // A file that fails doesn't stop the others.
    let missing = RemoteItem::file(home.join("missing"));
    let one = setup.item(&home, " one").await;
    let summary = finish(
        &setup
            .files
            .download(vec![missing, one.clone()], back.clone()),
    )
    .await;
    assert_eq!((summary.copied, summary.failed.len()), (1, 1));
    assert_eq!(summary.failed[0].0, "missing");
    assert_eq!(names(&back), [" one", "tree"]);

    setup.files.create_folder(home.join("new")).await.unwrap();
    let again = setup.files.create_folder(home.join("new")).await;
    assert!(!failure(again).is_empty());
    let rename = |to: &str| setup.files.rename(one.path.clone(), home.join(to));
    assert_eq!(
        failure(rename("new").await),
        "Something with that name is already there."
    );
    rename("-two two").await.unwrap();
    assert_eq!(names(&setup.there("")), ["-two two", "new", "tree"]);

    let two = setup.item(&home, "-two two").await;
    setup.files.delete(vec![tree, two]).await.unwrap();
    assert_eq!(names(&setup.there("")), ["new"]);
    let root = RemoteItem {
        path: "/".into(),
        kind: Kind::Folder,
        link: false,
        size: None,
    };
    assert!(setup.files.delete(vec![root]).await.is_err());
    assert!(!failure(setup.files.list(home.join("gone")).await).is_empty());
    assert_eq!(*setup.session.status(), Status::Open);
}

#[tokio::test]
async fn files_are_copied_over_sftp() {
    let setup = Setup::sftp().await;
    // Nothing is opened before it is needed.
    assert_eq!(setup.running.seen.borrow().channels, 1);
    browse_and_copy(setup).await;
}

#[tokio::test]
async fn a_server_may_send_less_than_it_is_asked_for() {
    for most in [1, 1000, 20_000] {
        let setup = Setup::new(|folder| {
            FileSupport::Sftp(SftpFolder {
                most: Some(most),
                ..sftp_folder(folder)
            })
        })
        .await;
        let content = big(most * 99 + 1);
        fs::write(setup.there("file"), &content).unwrap();
        let file = RemoteItem::file("/home/file".into());
        let transfer = setup.files.download(vec![file], setup.here(""));
        assert_eq!(finish(&transfer).await.copied, 1);
        assert_eq!(fs::read(setup.here("file")).unwrap(), content);
    }
}

#[cfg(unix)]
#[tokio::test]
async fn files_are_copied_with_scp_and_commands() {
    browse_and_copy(Setup::new(|folder| FileSupport::Commands(folder.join("home"))).await).await;
}

#[cfg(unix)]
#[tokio::test]
async fn links_are_not_followed_by_accident() {
    use std::os::unix::fs::symlink;

    let sftp = Setup::sftp().await;
    let scp = Setup::new(|folder| FileSupport::Commands(folder.join("home"))).await;
    for setup in [sftp, scp] {
        let Access::Browse { home, .. } = setup.files.open().await.unwrap() else {
            panic!("can't browse");
        };
        fs::create_dir_all(setup.there("folder/inner")).unwrap();
        fs::create_dir(setup.there("precious")).unwrap();
        fs::write(setup.there("precious/file"), "keep").unwrap();
        for (target, name) in [
            ("../precious", "folder/to-folder"),
            ("../precious/file", "folder/to-file"),
            ("nowhere", "folder/broken"),
            ("..", "folder/loop"),
            ("precious", "chosen"),
        ] {
            symlink(target, setup.there(name)).unwrap();
        }
        let entries = setup.list(&home.join("folder")).await;
        let found: Vec<_> = (entries.iter())
            .map(|entry| (entry.link, entry.kind, entry.size))
            .collect();
        assert_eq!(
            found,
            [
                (true, Kind::Other, None),
                (false, Kind::Folder, None),
                (true, Kind::Folder, None),
                (true, Kind::File, Some(4)),
                (true, Kind::Folder, None),
            ]
        );
        let folder = setup.item(&home, "folder").await;
        let chosen = setup.item(&home, "chosen").await;
        let items = vec![folder.clone(), chosen.clone()];
        let summary = finish(&setup.files.download(items, setup.here(""))).await;
        assert_eq!((summary.copied, summary.skipped), (2, 3));
        assert_eq!(names(&setup.here("folder")), ["inner", "to-file"]);
        assert_eq!(names(&setup.here("chosen")), ["file"]);

        // The same the other way, and deleting a link leaves what it leads to.
        symlink("..", setup.here("folder/loop")).unwrap();
        let upload = (setup.files).upload(vec![setup.here("folder")], home.join("precious"));
        assert_eq!(finish(&upload).await.skipped, 1);
        assert_eq!(names(&setup.there("precious/folder")), ["inner", "to-file"]);
        setup.files.delete(vec![folder, chosen]).await.unwrap();
        assert_eq!(names(&setup.there("")), ["precious"]);
        assert_eq!(names(&setup.there("precious")), ["file", "folder"]);
    }
}

#[cfg(unix)]
#[tokio::test]
async fn a_name_does_not_have_to_be_text() {
    use std::ffi::OsStr;
    use std::os::unix::ffi::OsStrExt as _;

    let setup = Setup::new(|folder| FileSupport::Commands(folder.join("home"))).await;
    let Access::Browse { home, over_scp } = setup.files.open().await.unwrap() else {
        panic!("can't browse");
    };
    assert!(over_scp);
    // macOS only has names that are text.
    if fs::write(setup.there("").join(OsStr::from_bytes(b"\xff")), "x").is_err() {
        return;
    }
    let entries = setup.list(&home).await;
    assert_eq!(entries[0].name, b"\xff");
    let item = RemoteItem::new(&home, &entries[0]);
    let summary = finish(&setup.files.download(vec![item], setup.here(""))).await;
    assert_eq!(summary.copied, 1);
    assert_eq!(names(&setup.here("")), ["\u{fffd}"]);
}

#[tokio::test]
async fn a_device_with_only_scp_copies_what_is_typed() {
    let flash = Flash::default();
    let setup = Setup::new(|_| FileSupport::OnlyScp(flash.clone())).await;
    assert_eq!(setup.files.open().await, Ok(Access::TypePath));
    let image = big(300_000);
    fs::write(setup.here("image.bin"), &image).unwrap();
    fs::write(setup.here("too-big.bin"), big(1_000_001)).unwrap();
    fs::create_dir(setup.here("folder")).unwrap();
    let items = ["image.bin", "too-big.bin", "folder"].map(|name| setup.here(name));
    let upload = setup.files.upload(items.into(), "flash:".into());
    let summary = finish(&upload).await;
    assert_eq!(summary.copied, 1);
    let why: Vec<_> = (summary.failed.iter())
        .map(|(name, why)| (&**name, why.to_string()))
        .collect();
    assert_eq!(
        why,
        [
            ("folder", "This device only takes single files.".into()),
            ("too-big.bin", "The device says: Not enough space.".into()),
        ]
    );
    assert_eq!(flash.lock().unwrap()["flash:image.bin"], image);

    let items = ["flash:image.bin", "flash:none"].map(|path| RemoteItem::file(path.into()));
    let download = setup.files.download(items.into(), setup.here("back"));
    let summary = finish(&download).await;
    assert_eq!(
        summary.failed[0].1.to_string(),
        "The device says: %Error opening it (No such file)."
    );
    // The device sent another name along.
    assert_eq!(names(&setup.here("back")), ["image.bin"]);
    assert_eq!(fs::read(setup.here("back/image.bin")).unwrap(), image);
}

#[tokio::test]
async fn a_device_without_file_transfer_keeps_its_terminal() {
    let setup = Setup::new(|_| FileSupport::None).await;
    assert_eq!(setup.files.open().await, Err(FileError::Unsupported));
    let transfer = setup.files.upload(vec![setup.here("")], "/".into());
    let state = wait_for(&transfer, TransferState::has_ended).await;
    assert_eq!(*state, TransferState::Failed(FileError::Unsupported));
    setup.session.send("show clock").unwrap();
    wait_for_screen(&setup.session, |screen| {
        screen.lines.iter().any(|line| line.contains("show clock"))
    })
    .await;
}

#[tokio::test]
async fn a_cancelled_or_broken_copy_leaves_no_half_file() {
    let slow = |folder: &Path| {
        FileSupport::Sftp(SftpFolder {
            delay: Duration::from_millis(5),
            ..sftp_folder(folder)
        })
    };
    let setup = Setup::new(slow).await;
    fs::write(setup.here("big"), big(50_000_000)).unwrap();
    fs::write(setup.there("big"), "").unwrap();
    let copying = |state: &TransferState| matches!(state, TransferState::Copying(_));
    let upload = setup
        .files
        .upload(vec![setup.here("big")], "/home/new".into());
    // The folder isn't there.
    let state = wait_for(&upload, TransferState::has_ended).await;
    assert!(matches!(*state, TransferState::Failed(_)), "{state:?}");

    fs::remove_file(setup.there("big")).unwrap();
    let upload = setup.files.upload(vec![setup.here("big")], "/home".into());
    let waiting = setup.files.upload(vec![setup.here("big")], "/home".into());
    wait_for(&upload, copying).await;
    let mut changes = upload.clone();
    within_limit("some bytes", async {
        while upload.copied() == 0 {
            changes.changed().await;
        }
    })
    .await;
    assert_eq!(*waiting.state(), TransferState::Waiting);
    waiting.cancel();
    upload.cancel();
    for transfer in [&waiting, &upload] {
        let state = wait_for(transfer, TransferState::has_ended).await;
        assert_eq!(*state, TransferState::Cancelled);
    }
    assert!(names(&setup.there("")).is_empty());

    // A download that loses its connection.
    fs::write(setup.there("big"), big(200_000_000)).unwrap();
    let item = RemoteItem::file("/home/big".into());
    let download = setup.files.download(vec![item], setup.here("back"));
    let mut changes = download.clone();
    within_limit("some bytes", async {
        while download.copied() == 0 {
            changes.changed().await;
        }
    })
    .await;
    setup.session.close();
    let state = wait_for(&download, TransferState::has_ended).await;
    assert_eq!(*state, TransferState::Failed(FileError::Lost));
    assert!(names(&setup.here("back")).is_empty());
    wait_for_status(&setup.session, |status| matches!(status, Status::Closed(_))).await;
    assert!(setup.session.files().is_none());
}

#[tokio::test]
async fn files_can_be_opened_without_a_terminal() {
    let sftp = |folder: &Path| FileSupport::Sftp(sftp_folder(folder));
    let mut setup = Setup::with(sftp, true).await;
    assert_eq!(*setup.session.status(), Status::Open);
    fs::write(setup.there("file"), "x").unwrap();
    assert_eq!(setup.list(&"/home".into()).await.len(), 1);
    let seen = setup.running.seen.borrow().clone();
    assert_eq!((seen.channels, &*seen.terminal), (1, ""));
    setup.session.close();
    let hung_up = setup.running.seen.wait_for(|seen| seen.ended == 1);
    within_limit("the end", hung_up).await.unwrap();
}
