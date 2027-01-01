//! Saving what a session holds. Task 2.10's "Done when" is the first one: no TL1 login password in
//! it.

mod common;

use common::*;
use engine::{Event, HISTORY_LINES, History, MAX_OUTPUT, Session, create_terminal};

async fn read(mut history: History) -> String {
    let mut text = String::new();
    within_limit("the history", async {
        while let Some(part) = history.next().await.unwrap() {
            text.push_str(&part.text);
        }
    })
    .await;
    text
}

#[tokio::test]
async fn passwords_are_hidden() {
    let (device, link) = fake_device();
    let session = Session::open(device, SIZE, create_terminal).unwrap();
    let link = link.await.unwrap();
    print(
        &link,
        "Password: secret\r\n< ACT-USER::TEST:1::\"SE:CRET\";\r\n\r\nM  1 COMPLD\r\n;\r\n\
         < ACT-USER::TEST:2::\r\nSECRET;\r\n< ",
    )
    .await;
    wait_for_screen(&session, |screen| screen.lines[7] == "<").await;
    let expected = "Password: ****\n< ACT-USER::TEST:1::****;\n\nM  1 COMPLD\n;\n\
                    < ACT-USER::TEST:2::\n****;\n<\n";
    // Two at once.
    let (first, second) = (session.history(), session.history());
    assert_eq!(read(first).await, expected);
    assert_eq!(read(second).await, expected);
}

#[tokio::test]
async fn a_full_history_is_saved_while_output_goes_on() {
    let (device, link) = fake_device();
    let session = Session::open(device, SIZE, create_terminal).unwrap();
    let link = link.await.unwrap();
    link.events.send(Event::Opened).await.unwrap();
    let text: String = (0..HISTORY_LINES)
        .map(|i| format!("line {i}\r\n"))
        .collect();
    for piece in text.as_bytes().chunks(MAX_OUTPUT) {
        print(&link, piece).await;
    }
    print(&link, "$").await;
    wait_for_screen(&session, |screen| screen.lines[23] == "$").await;
    // One that is given up doesn't hold up the next.
    drop(session.history());
    let history = session.history();
    for i in 0..200 {
        print(&link, format!("\r\nlater {i}")).await;
    }
    // Closing the tab cuts nothing off.
    drop(session);
    let saved = read(history).await;
    let mut expected = text.replace('\r', "");
    expected.push_str("$\n");
    assert!(saved.starts_with(&expected), "{} bytes", saved.len());
}
