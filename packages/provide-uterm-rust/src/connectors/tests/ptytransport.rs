// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! `pty_test.go`, `pty_failure_test.go` and `shell_test.go`, with real
//! children. None may outlive its test.

use rustix::process::{test_kill_process, Pid};

use super::super::PtyTransport;
use super::*;
use crate::processgroup::{
    self,
    tests::{forking, nobody_is_left},
};
use crate::termsession::{Options, TransportSession};
use crate::transports::CloseInitiator;

fn argv(command: &[&str]) -> Vec<String> {
    command.iter().map(|&arg| arg.to_owned()).collect()
}

async fn running(command: &[&str]) -> PtyTransport {
    let transport = PtyTransport::new(argv(command));
    connect(&transport).await.expect("connect");
    transport
}

async fn connect(transport: &PtyTransport) -> Result<(), TransportError> {
    transport.connect("", 0, &ConnectOptions::default()).await
}

async fn read_until(transport: &PtyTransport, text: &str, max_bytes: usize) -> String {
    let mut got = String::new();
    let reading = async {
        while !got.contains(text) {
            let data = transport.receive(max_bytes, SOON).await.expect("output");
            assert!(data.len() <= max_bytes);
            got.push_str(&String::from_utf8_lossy(&data));
        }
    };
    let read = tokio::time::timeout(SOON, reading).await;
    read.unwrap_or_else(|_| panic!("never {text:?}"));
    got
}

fn pid(transport: &PtyTransport) -> Pid {
    let pid = transport.child_pid().expect("a child");
    Pid::from_raw(i32::try_from(pid).expect("a pid")).expect("a pid")
}

#[tokio::test]
async fn a_command_is_talked_to() {
    let transport = PtyTransport::new(argv(&["cat"]));
    assert!(!transport.is_connected());
    assert!(matches!(
        transport.send(b"x").await,
        Err(TransportError::NotConnected)
    ));
    assert!(matches!(
        transport.receive(1, SOON).await,
        Err(TransportError::NotConnected)
    ));
    connect(&transport).await.expect("connect");
    assert!(transport.is_connected());
    transport.send(b"ping-pty\n").await.expect("send");
    // A byte at a time: the rest stays in the terminal.
    read_until(&transport, "ping-pty", 1).await;
    let child = pid(&transport);
    transport.disconnect().await.expect("disconnect");
    test_kill_process(child).expect_err("reaped");
    transport.disconnect().await.expect("disconnect again");
    assert!(!transport.is_connected());
}

#[tokio::test]
async fn a_terminal_has_the_size_asked_for() {
    let transport = PtyTransport::new(argv(&["/bin/sh", "-c", "stty size; exec cat"]));
    let options = ConnectOptions {
        cols: 100,
        rows: 40,
        ..ConnectOptions::default()
    };
    transport.connect("", 0, &options).await.expect("connect");
    read_until(&transport, "40 100", 64).await;
    let none = ConnectOptions { cols: 0, ..options };
    transport.connect("", 0, &none).await.expect_err("no size");
    transport.disconnect().await.expect("disconnect");
}

#[test]
fn the_shell_is_the_default() {
    let default = PtyTransport::new(Vec::new());
    assert_eq!(default.argv_with(Some("/usr/bin/fish")), ["/usr/bin/fish"]);
    assert_eq!(default.argv_with(Some("")), ["/bin/sh"]);
    assert_eq!(default.argv_with(None), ["/bin/sh"]);
    let explicit = PtyTransport::new(argv(&["cat", "-u"]));
    assert_eq!(explicit.argv_with(Some("/bin/zsh")), ["cat", "-u"]);
}

#[tokio::test]
async fn a_command_that_cannot_run_is_an_error() {
    let dir = tempfile::tempdir().expect("tempdir");
    let missing = dir.path().join("definitely-not-a-binary");
    let missing = missing.to_str().expect("a path");
    let long = "x".repeat(1 << 20);
    for command in [&[missing][..], &[""], &["cat", "a\0b"], &["cat", &long]] {
        let transport = PtyTransport::new(argv(command));
        connect(&transport).await.expect_err("not a command");
        assert!(!transport.is_connected());
    }
}

#[tokio::test]
async fn a_quiet_terminal_is_no_error() {
    let transport = running(&["cat"]).await;
    let brief = Duration::from_millis(20);
    assert_eq!(transport.receive(64, brief).await.expect("none"), b"");
    transport.receive(0, brief).await.expect_err("no size");
    transport.disconnect().await.expect("disconnect");
}

#[tokio::test]
async fn an_exit_is_the_far_ends_close() {
    let transport = running(&["true"]).await;
    let error = loop {
        match transport.receive(64, SOON).await {
            Ok(_) => {}
            Err(error) => break error,
        }
    };
    let TransportError::Closed(closed) = error else {
        panic!("want a close, got {error:?}");
    };
    assert_eq!(closed.close.summary(), "remote close child exited");
    assert!(!transport.is_connected());
}

/// macOS drops it 0.6 s after the end, unless somebody has the terminal open.
#[tokio::test]
async fn the_last_output_waits_for_its_reader() {
    let transport = running(&["echo", "bye"]).await;
    tokio::time::sleep(Duration::from_millis(1500)).await;
    read_until(&transport, "bye\r\n", 64).await;
    let ended = transport.receive(64, SOON).await;
    assert!(matches!(ended, Err(TransportError::Closed(_))), "{ended:?}");
}

#[tokio::test]
async fn disconnecting_wakes_whoever_waits() {
    let transport = running(&["cat"]).await;
    let (received, disconnected) =
        tokio::join!(transport.receive(64, SOON), transport.disconnect());
    disconnected.expect("disconnect");
    let Err(TransportError::Closed(closed)) = received else {
        panic!("want a close, got {received:?}");
    };
    assert_eq!(closed.close.initiator, CloseInitiator::Local);
}

/// `sleep` never reads, so its terminal fills up.
#[tokio::test]
async fn a_child_that_stops_reading_is_given_up_on() {
    let transport = PtyTransport::new(argv(&["/bin/sh", "-c", "stty raw; echo up; sleep 60"]));
    let options = ConnectOptions {
        write_timeout: Duration::from_millis(100),
        ..ConnectOptions::default()
    };
    transport.connect("", 0, &options).await.expect("connect");
    read_until(&transport, "up", 64).await;
    let group = pid(&transport);
    let flood = vec![b'x'; 1 << 20];
    let error = transport.send(&flood).await.expect_err("full");
    assert!(matches!(error, TransportError::Closed(_)), "{error:?}");
    assert!(!transport.is_connected());
    // The `sleep` as well as the shell that ran it.
    eventually("the group is gone", || {
        !processgroup::is_alive(group.as_raw_pid())
    })
    .await;
}

#[tokio::test]
async fn a_dropped_transport_takes_its_children_along() {
    let transport = running(&["/bin/sh", "-c", "sleep 60 & echo up; wait"]).await;
    read_until(&transport, "up", 64).await;
    let group = pid(&transport);
    drop(transport);
    eventually("the group is gone", || {
        !processgroup::is_alive(group.as_raw_pid())
    })
    .await;
}

/// On macOS a program is not gone before its output is read.
#[tokio::test]
async fn whoever_has_unread_output_goes_too() {
    for script in ["echo unread; exec cat", "echo unread"] {
        let transport = running(&["/bin/sh", "-c", script]).await;
        let group = pid(&transport);
        tokio::time::sleep(Duration::from_millis(300)).await;
        drop(transport);
        eventually("the child is reaped", || test_kill_process(group).is_err()).await;
    }
}

#[tokio::test]
async fn whoever_is_forked_during_the_kill_is_killed_too() {
    for round in 0..6 {
        let transport = running(&["/bin/sh", "-c", &forking()]).await;
        read_until(&transport, "up", 64).await;
        let group = pid(&transport);
        if round % 2 == 0 {
            transport.disconnect().await.expect("disconnect");
        }
        drop(transport);
        nobody_is_left(group.as_raw_pid()).await;
    }
}

/// A connector over a program, as somebody may make one of their own.
fn program(command: &[&str], cols: u16, rows: u16) -> TransportConnector {
    let label = Label {
        session_id: "sh".into(),
        kind: "program",
        upstream: vec![("upstream", "local program".into())],
    };
    let command = argv(command);
    let build = move || {
        let transport = Arc::new(PtyTransport::new(command.clone()));
        let spawned = Arc::clone(&transport);
        let size = ConnectOptions {
            cols,
            rows,
            ..ConnectOptions::default()
        };
        let connect = Box::new(move || {
            let (transport, size) = (Arc::clone(&spawned), size.clone());
            Box::pin(async move { transport.connect("", 0, &size).await }) as _
        });
        let options = Options {
            cols,
            rows,
            send_encoding: SendEncoding::Utf8,
            receive_encoding: Encoding::Utf8,
            control_frames: false,
        };
        TransportSession::new(transport, connect, options).map(Arc::new)
    };
    TransportConnector::new(label, InputMode::Open, Box::new(build))
}

#[tokio::test]
async fn a_connector_over_it_runs_what_is_typed() {
    let connector = program(&["/bin/sh"], 100, 30);
    connector.start().await.expect("start");
    // Spelt so that the echo of the input does not count as its output.
    let typed = "echo uterm-$((40+2)) $(stty size)\n";
    connector.handle_input(typed).await.expect("input");
    shows(&connector, "uterm-42 30 100").await;
    let snapshot = connector.snapshot();
    assert_eq!((snapshot.cols, snapshot.rows), (100, 30));
    assert!(connector.analysis().contains("\nupstream: local program\n"));
    connector.handle_input("exit\n").await.expect("input");
    eventually("the exit", || !connector.is_connected()).await;
    let session = connector.session().expect("a session");
    let close = session.close_info().expect("a close");
    assert_eq!(close.summary(), "remote close child exited");
    connector.stop().await.expect("stop");
}

#[tokio::test]
async fn a_program_writes_utf_8() {
    let print = r"printf '\344\270\255\303\251!'; exec cat";
    let connector = program(&["/bin/sh", "-c", print], 80, 25);
    connector.start().await.expect("start");
    shows(&connector, "中é!").await;
    connector.stop().await.expect("stop");
}

#[tokio::test]
async fn the_users_own_shell_starts_and_stops() {
    let connector = program(&[], 80, 25);
    connector.start().await.expect("start");
    assert!(connector.is_connected());
    connector.stop().await.expect("stop");
}

/// Whoever may type in the session can print it all.
#[tokio::test]
async fn the_servers_own_environment_stays_with_the_server() {
    // Cargo sets this one for every test, as an operator sets a secret.
    const OF_THE_SERVER: &str = "CARGO_MANIFEST_DIR";
    assert!(std::env::var_os(OF_THE_SERVER).is_some());
    // Names only, so that a failure prints nobody's secrets.
    let script = "env | sed 's/=.*//'; echo over";
    let transport = running(&["/bin/sh", "-c", script]).await;
    let printed = read_until(&transport, "over", 4096).await;
    let names: Vec<_> = printed.lines().collect();
    assert!(!names.contains(&OF_THE_SERVER));
    assert!(names.contains(&"PATH"));
}
