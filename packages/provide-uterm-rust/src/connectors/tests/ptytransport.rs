// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! The `pty` connector and its transport, with real programs. How those are
//! started and ended is the `pty` module's, and tested there.

use rustix::process::{test_kill_process, Pid};
use serde_json::json;

use super::super::{build, PtyTransport};
use super::*;
use crate::pty::PtyConnector;
use crate::transports::{CloseInitiator, TransportClose};

/// A transport for a shell that runs `script`.
fn transport(script: &str) -> PtyTransport {
    let settings = config(&json!({"command": "/bin/sh", "args": ["-c", script]}));
    let program = PtyConnector::new("sh", "Shell", settings).expect("valid");
    PtyTransport::new(Arc::new(program))
}

async fn connect(transport: &PtyTransport) -> Result<(), TransportError> {
    transport.connect("", 0, &ConnectOptions::default()).await
}

async fn running(script: &str) -> PtyTransport {
    let transport = transport(script);
    connect(&transport).await.expect("connect");
    transport
}

async fn read_until(transport: &PtyTransport, text: &str, max_bytes: usize) -> String {
    let mut got: Vec<u8> = Vec::new();
    let reading = async {
        // Looked for in what is new only: all of it each time takes too long.
        let mut looked_at = 0;
        while !got[looked_at..]
            .windows(text.len())
            .any(|w| w == text.as_bytes())
        {
            looked_at = got.len().saturating_sub(text.len());
            let data = transport.receive(max_bytes, SOON).await.expect("output");
            assert!((1..=max_bytes).contains(&data.len()));
            got.extend(data);
        }
    };
    let read = tokio::time::timeout(SOON, reading).await;
    read.unwrap_or_else(|_| panic!("never {text:?}"));
    String::from_utf8(got).expect("UTF-8")
}

/// What the end is, once all that was printed has been received.
async fn end_of(transport: &PtyTransport) -> TransportClose {
    loop {
        match transport.receive(64, SOON).await {
            Ok(_) => {}
            Err(TransportError::Closed(closed)) => return closed.close,
            Err(error) => panic!("want a close, got {error:?}"),
        }
    }
}

/// Waits for the end of the program that printed its pid first.
async fn is_gone(shown: &str) {
    let pid = shown
        .split(' ')
        .next()
        .unwrap_or_default()
        .parse()
        .ok()
        .and_then(Pid::from_raw);
    let pid = pid.expect("a pid");
    eventually("the program is gone", || test_kill_process(pid).is_err()).await;
}

#[tokio::test]
async fn a_program_is_talked_to() {
    let transport = transport("echo $$ up; exec cat");
    assert!(!transport.is_connected());
    let refused = transport.send(b"x").await;
    assert!(matches!(refused, Err(TransportError::NotConnected)));
    let refused = transport.receive(1, SOON).await;
    assert!(matches!(refused, Err(TransportError::NotConnected)));
    connect(&transport).await.expect("connect");
    assert!(transport.is_connected());
    // A byte at a time: the rest is kept.
    let shown = read_until(&transport, "up", 1).await;
    transport.send(b"ping-pty\n").await.expect("send");
    read_until(&transport, "ping-pty", 64).await;
    transport.disconnect().await.expect("disconnect");
    is_gone(&shown).await;
    transport.disconnect().await.expect("disconnect again");
    assert!(!transport.is_connected());
    // And once more from the start.
    connect(&transport).await.expect("connect");
    read_until(&transport, "up", 64).await;
    transport.disconnect().await.expect("disconnect");
}

#[tokio::test]
async fn a_program_that_cannot_run_is_an_error() {
    let dir = tempfile::tempdir().expect("tempdir");
    let missing = dir.path().join("definitely-not-a-binary");
    let settings = config(&json!({"command": missing.to_str()}));
    let program = PtyConnector::new("s", "S", settings).expect("valid");
    let transport = PtyTransport::new(Arc::new(program));
    let error = connect(&transport).await.expect_err("not a program");
    assert!(error.to_string().contains("definitely-not-a-binary"));
    assert!(!transport.is_connected());
}

#[tokio::test]
async fn a_quiet_terminal_is_no_error() {
    let transport = running("exec cat").await;
    let brief = Duration::from_millis(20);
    assert_eq!(transport.receive(64, brief).await.expect("none"), b"");
    transport.receive(0, brief).await.expect_err("no size");
    transport.disconnect().await.expect("disconnect");
}

/// macOS drops it 0.6 s after the end, unless somebody has the terminal open.
#[tokio::test]
async fn an_exit_is_the_far_ends_close_after_its_last_words() {
    let transport = running("echo bye").await;
    tokio::time::sleep(Duration::from_millis(1500)).await;
    read_until(&transport, "bye\r\n", 64).await;
    assert_eq!(
        end_of(&transport).await.summary(),
        "remote close child exited"
    );
    assert!(!transport.is_connected());
    transport.disconnect().await.expect("disconnect");
}

#[tokio::test]
async fn disconnecting_wakes_whoever_waits() {
    let transport = running("exec cat").await;
    let (close, disconnected) = tokio::join!(end_of(&transport), transport.disconnect());
    disconnected.expect("disconnect");
    assert_eq!(close.initiator, CloseInitiator::Local);
}

/// More than may wait, and nobody reads it for a while.
#[tokio::test]
async fn nothing_is_lost_to_a_slow_reader() {
    let transport = running("seq 1 60000; echo over").await;
    tokio::time::sleep(Duration::from_millis(200)).await;
    let printed = read_until(&transport, "over", 1000).await;
    let wanted: Vec<String> = (1..=60000).map(|n| n.to_string()).collect();
    // Not by lines: macOS repeats a CR when the terminal was full at it.
    let mut words: Vec<&str> = printed.split_whitespace().collect();
    assert_eq!(words.pop(), Some("over"));
    assert_eq!(words, wanted);
    transport.disconnect().await.expect("disconnect");
}

#[tokio::test]
async fn a_dropped_transport_takes_its_program_along() {
    let transport = running("echo $$ up; sleep 60 & wait").await;
    let shown = read_until(&transport, "up", 64).await;
    drop(transport);
    is_gone(&shown).await;
}

fn pty(value: &Value) -> Box<dyn Connector> {
    build("sh", "Shell", "pty", &config(value)).expect("built")
}

#[tokio::test]
async fn a_connector_runs_what_is_typed() {
    let connector = pty(&json!({"command": "/bin/sh", "cols": 100, "rows": 30}));
    connector.start().await.expect("start");
    let typed = "echo uterm-$((40+2)) $(stty size)\n";
    connector.handle_input(typed).await.expect("input");
    shows(&*connector, "uterm-42 30 100").await;
    let snapshot = connector.snapshot();
    assert_eq!((snapshot.cols, snapshot.rows), (100, 30));
    // It has seen no prompt, and does not say that there is none.
    assert!(snapshot.prompt_detected.is_none());
    let analysis = connector.analysis();
    assert!(analysis.starts_with("[pty session analysis — worker: sh]\ncommand: /bin/sh\n"));
    connector.handle_input("exit\n").await.expect("input");
    eventually("the exit", || !connector.is_connected()).await;
    let close = connector.session().and_then(|session| session.close_info());
    let close = close.expect("a close");
    assert_eq!(close.summary(), "remote close child exited");
    // A start after that is a new program.
    connector.start().await.expect("start");
    connector.handle_input("echo again\n").await.expect("input");
    shows(&*connector, "again").await;
    connector.stop().await.expect("stop");
}

/// Somebody types after the program has ended.
#[tokio::test]
async fn a_program_is_heard_to_its_end() {
    let connector = pty(&json!({"command": "/bin/echo", "args": ["last words"]}));
    for _ in 0..5 {
        connector.start().await.expect("start");
        tokio::time::sleep(Duration::from_millis(100)).await;
        connector.handle_input("typed\n").await.expect("input");
        eventually("the end", || !connector.is_connected()).await;
        shows(&*connector, "last words").await;
        connector.handle_input("typed\n").await.expect("input");
        connector.stop().await.expect("stop");
    }
}

#[tokio::test]
async fn a_connector_says_why_its_program_cannot_run() {
    let connector = pty(&json!({"command": "/definitely/not/a/program"}));
    let error = connector.start().await.expect_err("no program").to_string();
    assert_eq!(
        error,
        "cannot run /definitely/not/a/program: no such file or directory"
    );
}

#[tokio::test]
async fn a_program_writes_utf_8() {
    let print = r"printf '\344\270\255\303\251!'; exec cat";
    let connector = pty(&json!({"command": "/bin/sh", "args": ["-c", print]}));
    connector.start().await.expect("start");
    shows(&*connector, "中é!").await;
    connector.stop().await.expect("stop");
}

#[test]
fn a_connector_checks_its_configuration() {
    for (value, wrong) in [
        (json!({}), "command"),
        (json!({"command": "sh"}), "absolute"),
        (json!({"command": "/bin/sh", "cwd": "/"}), "cwd"),
        (json!({"command": "/bin/sh", "cols": 2049}), "2049"),
        (json!({"command": "/bin/sh", "input_mode": "x"}), "x"),
    ] {
        let refused = build("s", "S", "pty", &config(&value)).err();
        let refused = refused.expect(wrong).to_string();
        assert!(refused.contains(wrong), "{refused}");
    }
}
