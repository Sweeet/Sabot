//! Task 0.5's "Done when": run a command in a real local shell and read the result, with no window.

mod common;

use common::*;
use engine::{
    CloseReason, LocalShell, Session, ShellNamed, Size, Status, create_terminal, installed_shells,
};

const ENTER: &str = if cfg!(windows) { "\r" } else { "\n" };

/// The shell echoes what is typed, so the typed form must differ from the result.
const PRINT_RESULT: &str = if cfg!(windows) {
    "echo res^ult-1234"
} else {
    r"echo res\ult-1234"
};

fn shell() -> LocalShell {
    LocalShell {
        program: Some(if cfg!(windows) { "cmd.exe" } else { "/bin/sh" }.into()),
        ..LocalShell::default()
    }
}

fn type_line(session: &Session, line: &str) {
    session.send(format!("{line}{ENTER}")).unwrap();
}

#[tokio::test]
async fn runs_a_command_and_reads_the_result() {
    let (session, mut output) = Session::open_subscribed(shell(), SIZE, create_terminal).unwrap();
    type_line(&session, PRINT_RESULT);

    wait_for_text(&mut output, "result-1234").await;
    wait_for_screen(&session, |screen| {
        screen.lines.iter().any(|line| line.contains("result-1234"))
    })
    .await;
    assert_eq!(*session.status(), Status::Open);
}

#[tokio::test]
async fn the_default_shell_starts() {
    let session = Session::open(LocalShell::default(), SIZE, create_terminal).unwrap();
    type_line(&session, "exit");
    wait_for_status(&session, |status| {
        matches!(status, Status::Closed(CloseReason::Exited { .. }))
    })
    .await;
}

#[tokio::test]
async fn every_installed_shell_starts_by_name() {
    let shells = installed_shells();
    assert!(!shells.is_empty());
    for installed in shells {
        println!("{installed:?}");
        let name = ShellNamed(installed.name.to_uppercase());
        let session = Session::open(name, SIZE, create_terminal).unwrap();
        let exited = Status::Closed(CloseReason::Exited { code: 3 });
        within_limit(&installed.name, async {
            while *session.status() != exited {
                // What the Enter key sends. PowerShell on macOS and Linux takes "\n" as a new line
                // in the same command. That is also what it gets if it isn't ready yet, so repeat.
                let _ = session.send("exit 3\r");
                tokio::time::sleep(std::time::Duration::from_millis(300)).await;
            }
        })
        .await;
    }
}

#[tokio::test]
async fn an_unknown_name_lists_the_installed_shells() {
    let session = Session::open(ShellNamed("nothing".into()), SIZE, create_terminal).unwrap();
    let first = installed_shells().remove(0).name;
    wait_for_status(&session, |status| match status {
        Status::Closed(CloseReason::Failed(reason)) => reason.contains(&first),
        _ => false,
    })
    .await;
}

#[cfg(unix)]
#[tokio::test]
async fn a_login_shell_says_so() {
    let shell = LocalShell {
        login: true,
        ..shell()
    };
    let (session, mut output) = Session::open_subscribed(shell, SIZE, create_terminal).unwrap();
    type_line(&session, r"echo na\me=$0=$SHELL=");
    wait_for_text(&mut output, "name=-sh=/bin/sh=").await;
}

#[tokio::test]
async fn reports_the_exit_code_after_the_last_output() {
    let (session, mut output) = Session::open_subscribed(shell(), SIZE, create_terminal).unwrap();
    type_line(&session, &format!("{PRINT_RESULT}&& exit 3"));

    wait_for_text(&mut output, "result-1234").await;
    let exited = Status::Closed(CloseReason::Exited { code: 3 });
    wait_for_status(&session, |status| *status == exited).await;
    assert!(session.send("too late").is_err());
}

#[tokio::test]
async fn a_missing_program_is_reported() {
    let shell = LocalShell {
        program: Some("no-such-program-here".into()),
        ..LocalShell::default()
    };
    let session = Session::open(shell, SIZE, create_terminal).unwrap();
    wait_for_status(&session, |status| {
        matches!(status, Status::Closed(CloseReason::Failed(_)))
    })
    .await;
}

#[tokio::test]
async fn the_shell_sees_a_resize() {
    let (session, mut output) = Session::open_subscribed(shell(), SIZE, create_terminal).unwrap();
    // Wait for the shell, so this tests a resize and not the starting size.
    type_line(&session, PRINT_RESULT);
    wait_for_text(&mut output, "result-1234").await;

    session.resize(Size {
        columns: 117,
        rows: 40,
    });
    wait_for_screen(&session, |screen| screen.size.columns == 117).await;
    // The resize reaches the shell on another thread, so ask until the answer changes.
    within_limit("the new width", async {
        loop {
            type_line(
                &session,
                if cfg!(windows) {
                    "mode con"
                } else {
                    "stty size"
                },
            );
            tokio::time::sleep(std::time::Duration::from_millis(300)).await;
            if session.screen().lines.iter().any(|l| l.contains("117")) {
                break;
            }
        }
    })
    .await;
}

#[tokio::test]
async fn ctrl_c_stops_a_flood() {
    let (session, mut output) = Session::open_subscribed(shell(), SIZE, create_terminal).unwrap();
    type_line(
        &session,
        if cfg!(windows) {
            "for /l %i in (0,0,1) do @echo flooding"
        } else {
            "while :; do echo flooding; done"
        },
    );
    // Past the echo of the command itself.
    for _ in 0..50 {
        wait_for_text(&mut output, "flooding").await;
    }
    session.send("\x03").unwrap();
    type_line(&session, PRINT_RESULT);
    wait_for_text(&mut output, "result-1234").await;
}

/// `nohup`-style jobs keep the terminal open after the shell has gone.
#[cfg(unix)]
#[tokio::test]
async fn a_background_job_does_not_keep_the_session_open() {
    let session = Session::open(shell(), SIZE, create_terminal).unwrap();
    let started = std::time::Instant::now();
    type_line(&session, "(trap '' HUP; sleep 15) & exit 0");
    wait_for_status(&session, |status| matches!(status, Status::Closed(_))).await;
    assert!(started.elapsed().as_secs() < 10);
}

#[cfg(unix)]
#[tokio::test]
async fn dropping_the_session_ends_the_shell() {
    let (session, mut output) = Session::open_subscribed(shell(), SIZE, create_terminal).unwrap();
    type_line(&session, r"echo pi\d=$$=en\d");
    let seen = wait_for_text(&mut output, "=end").await;
    let pid = seen.split("pid=").nth(1).unwrap();
    let pid = pid.split('=').next().unwrap().to_owned();
    let running = || {
        let mut kill = std::process::Command::new("kill");
        kill.args(["-0", &pid]).stderr(std::process::Stdio::null());
        kill.status().unwrap().success()
    };
    assert!(running());

    drop((session, output));
    within_limit("the shell to end", async {
        while running() {
            tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        }
    })
    .await;
}
