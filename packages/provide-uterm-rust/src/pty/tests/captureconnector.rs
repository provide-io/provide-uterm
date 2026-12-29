// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

use std::os::unix::fs::PermissionsExt;

use serde_json::json;
use tokio::io::AsyncReadExt;
use tokio::net::UnixListener;

use super::*;
use crate::pty::captureconnector::{expected_stdin_path, is_descendant_of, login_pid};

const PAM_SESSION: &str = "pam-alice-capture-1234-98765";
const PAM_SOCKET: &str = "/run/uterm-cap-1234.sock";
const PAM_STDIN: &str = "/run/uterm-cap-1234.stdin.sock";

fn build(config: Value) -> Result<CaptureConnector, PtyError> {
    CaptureConnector::new(PAM_SESSION, "disp", object(config))
}

/// A connector fed through its queue, with no socket on disk, that takes
/// every peer for the login's.
fn attached() -> CaptureConnector {
    let mut connector = build(json!({"socket_path": PAM_SOCKET})).unwrap();
    connector.is_descendant = |_, _| true;
    connector.attach();
    connector
}

fn push(connector: &CaptureConnector, channel: u8, data: &[u8], peer_pid: Option<i32>) {
    connector.capture_socket().queue().push(CaptureFrame {
        channel,
        data: data.into(),
        peer_pid,
    });
}

fn geometry(cols: u16, rows: u16) -> Vec<u8> {
    [cols.to_be_bytes(), rows.to_be_bytes()].concat()
}

#[test]
fn configurations() {
    assert_err(build(json!({})), "requires 'socket_path'");
    let with = |key: &str, value: Value| build(json!({"socket_path": "/tmp/x.sock", key: value}));
    assert_err(with("bogus", json!(1)), "unknown config keys");
    assert_err(with("socket_path", json!("relative.sock")), "absolute");
    assert_err(with("socket_mode", json!(0o644)), "got: 0o644");
    assert_err(with("socket_mode", json!("0o660")), "must be an integer");
    assert!(with("socket_mode", json!(0o660)).is_ok());
    assert_err(with("cols", json!(0)), "cols must be between");
    assert_err(with("stdin_socket_path", json!(5)), "must be a string");
    for good in [json!(2.5), json!(7), json!("1.5"), json!(null)] {
        assert!(with("connect_timeout_s", good).is_ok());
    }
    for bad in [
        json!(0),
        json!(-1),
        json!(1e300),
        json!("nan"),
        json!("x"),
        json!([]),
    ] {
        assert_err(with("connect_timeout_s", bad), "connect_timeout_s must be");
    }
    let connector = with("cols", json!(100)).unwrap();
    assert_eq!(connector.display_name(), "disp");
}

#[tokio::test]
async fn output_through_the_socket() {
    let dir = short_dir();
    let path = socket_in(&dir, "c");
    let connector =
        build(json!({"socket_path": path, "cols": 100, "rows": 40, "socket_mode": 0o660})).unwrap();
    assert!(connector.poll_messages().is_empty() && !connector.is_connected());
    connector.start().await.unwrap();
    assert!(connector.is_connected());
    let bits = std::fs::metadata(&path).unwrap().permissions().mode();
    assert_eq!(bits & 0o777, 0o660);

    send(&path, &frame(CHANNEL_STDOUT, b"line1\nline2\r\n")).await;
    let frames = until(|| Some(connector.poll_messages()).filter(|f| !f.is_empty())).await;
    assert_eq!(kinds(&frames), ["term"]);
    assert_eq!(frames[0]["data"], "line1\r\nline2\r\n");

    let snapshot = connector.snapshot();
    assert_eq!(snapshot["screen"], "line1\r\nline2\r\n");
    assert_eq!(
        (&snapshot["cols"], &snapshot["rows"]),
        (&json!(100), &json!(40))
    );
    assert_eq!(snapshot["cursor"], json!({"x": 0, "y": 0}));
    assert_eq!(snapshot["prompt_detected"], Value::Null);

    assert_eq!(
        connector.clear(),
        [object(json!({"type": "term", "data": ""}))]
    );
    assert_eq!(connector.snapshot()["screen"], "");
    connector.stop().await.unwrap();
    connector.stop().await.unwrap();
    assert!(!connector.is_connected());
}

#[tokio::test]
async fn a_failed_bind_is_reported() {
    let connector = build(json!({"socket_path": MISSING_DIR_SOCKET})).unwrap();
    assert_err(connector.start().await, "bind socket");
    assert!(!connector.is_connected());
}

#[test]
fn analysis_counts_what_arrived() {
    let connector = attached();
    let start = format!(
        "CaptureConnector socket='{PAM_SOCKET}' connected=True buffer_len=0 \
         stdin_keystrokes=0 outbound_connections=0 shim[no report yet]"
    );
    assert_eq!(connector.analysis(), start);
    push(&connector, CHANNEL_STDIN, b"x", None);
    push(&connector, CHANNEL_CONNECT, b"10.0.0.1:22", None);
    push(&connector, CHANNEL_STATS, b"attempts=1", None);
    push(&connector, 0x7f, b"later protocol", None);
    assert_eq!(connector.poll_messages().len(), 0);
    let end =
        "stdin_keystrokes=1 outbound_connections=1 shim[attempts=1] recent_connect='10.0.0.1:22'";
    assert!(connector.analysis().ends_with(end));
}

#[test]
fn what_is_kept_is_bounded() {
    let connector = attached();
    push(&connector, CHANNEL_STDOUT, &vec![b'a'; 65536 + 2048], None);
    for _ in 0..101 {
        push(&connector, CHANNEL_CONNECT, &[b'c'; 10_000], None);
    }
    push(&connector, CHANNEL_STATS, "é".repeat(5000).as_bytes(), None);
    connector.poll_messages();
    assert_eq!(connector.counts(), (65536, 100));
    let analysis = connector.analysis();
    assert!(analysis.contains(&format!("shim[{}]", "é".repeat(200))));
    assert!(analysis.ends_with(&format!("'{}'", "c".repeat(1024))));
}

#[test]
fn modes_and_controls() {
    let connector = attached();
    for mode in ["hijack", "open"] {
        let hello = object(json!({"type": "worker_hello", "input_mode": mode}));
        assert_eq!(connector.set_mode(mode), [hello]);
    }
    assert_eq!(connector.handle_control("pause").len(), 0);
}

#[test]
fn a_geometry_frame_resizes_and_repaints_after_the_output() {
    let connector = attached();
    push(&connector, CHANNEL_STDOUT, b"x", None);
    push(&connector, CHANNEL_GEOMETRY, &geometry(100, 40), None);
    push(&connector, CHANNEL_GEOMETRY, &geometry(120, 30), None);
    assert_eq!(
        kinds(&connector.poll_messages()),
        ["term", "snapshot 120x30"]
    );
    assert_eq!(connector.size(), TerminalSize::new(120, 30).unwrap());
    // The same size, and there and back again, repaint nothing.
    for sizes in [&[(120, 30)][..], &[(1, 1), (120, 30)]] {
        for &(cols, rows) in sizes {
            push(&connector, CHANNEL_GEOMETRY, &geometry(cols, rows), None);
        }
        assert_eq!(connector.poll_messages().len(), 0);
    }
}

#[test]
fn malformed_geometry_is_ignored() {
    let connector = attached();
    for payload in [
        vec![],
        vec![0, 0x64, 0],
        vec![0, 0x64, 0, 0x28, 0],
        geometry(1001, 40),
        geometry(40, 1001),
        geometry(0, 40),
    ] {
        assert_eq!(parse_geometry(&payload), None);
        push(&connector, CHANNEL_GEOMETRY, &payload, None);
        assert_eq!(connector.poll_messages().len(), 0);
    }
    assert_eq!(connector.size(), TerminalSize::DEFAULT);
}

#[test]
fn a_size_can_be_restored() {
    let connector = attached();
    connector.set_size(TerminalSize::new(120, 40).unwrap());
    assert_eq!(kinds(&[connector.snapshot()]), ["snapshot 120x40"]);
    assert_eq!(connector.poll_messages().len(), 0);
}

/// The term data each chunk produced, polled one at a time.
fn stream(connector: &CaptureConnector, chunks: &[&[u8]]) -> Vec<String> {
    chunks
        .iter()
        .map(|chunk| {
            push(connector, CHANNEL_STDOUT, chunk, None);
            let frames = connector.poll_messages();
            frames.iter().map(|f| f["data"].as_str().unwrap()).collect()
        })
        .collect()
}

#[test]
fn characters_split_across_frames_are_joined() {
    assert_eq!(stream(&attached(), &[b"\xe2", b"\x82\xac"]), ["", "€"]);
    assert_eq!(
        stream(&attached(), &[b"\xe2", b"\x82", b"\xac"]),
        ["", "", "€"]
    );
    assert_eq!(stream(&attached(), &[b"a\xffb"]), ["a\u{fffd}b"]);
    assert_eq!(stream(&attached(), &[b"\xe2\x82", b"x"]), ["", "\u{fffd}x"]);
    let whole = "a😀b".as_bytes();
    for cut in 2..=4 {
        let (head, tail) = whole.split_at(cut);
        assert_eq!(stream(&attached(), &[head, tail]), ["a", "😀b"]);
    }
    let (first, second) = (attached(), attached());
    stream(&first, &[b"\xe2\x82"]);
    assert_eq!(stream(&second, &[b"z"]), ["z"]);
    assert_eq!(stream(&first, &[b"\xac"]), ["€"]);
}

#[test]
fn login_pids() {
    for (id, pid) in [
        (PAM_SESSION, Some(1234)),
        ("scratch-1", None),
        // Both the reference and Go refuse a hyphenated user here.
        ("pam-mary-ann-capture-77-1", Some(77)),
        ("pam-x-capture-1-capture-77-1", Some(77)),
        ("pam--capture-1-1", None),
        ("pam-a-capture-0-1", None),
        ("pam-a-capture-+5-1", None),
        ("pam-a-capture--5-1", None),
        ("pam-a-capture-99999999999-1", None),
        ("pam-a-capture-5", None),
    ] {
        assert_eq!(login_pid(id), pid, "{id}");
    }
}

#[test]
fn stdin_paths_follow_the_capture_path() {
    assert_eq!(expected_stdin_path(PAM_SOCKET), PAM_STDIN);
    assert_eq!(expected_stdin_path("/run/cap"), "/run/cap.stdin.sock");
}

#[test]
fn ancestry() {
    assert!(is_descendant_of(1234, 1234));
    assert!(!is_descendant_of(99_999_999, 1234));
    let pid = i32::try_from(std::process::id()).unwrap();
    let parent = i32::try_from(std::os::unix::process::parent_id()).unwrap();
    // Only Linux has the /proc this is read from.
    assert_eq!(is_descendant_of(pid, parent), cfg!(target_os = "linux"));
    assert!(!is_descendant_of(parent, pid));
}

#[test]
fn an_announced_keystroke_socket_is_checked() {
    let announce = |connector: &CaptureConnector, path: &[u8], pid| {
        push(connector, CHANNEL_INPUT, path, pid);
        connector.poll_messages();
        connector.stdin_path()
    };
    let refused: [(&[u8], Option<i32>); 4] = [
        (b"/run/evil.sock", Some(1234)),
        (b"relative/path", Some(1234)),
        (b"/run/\xff.sock", Some(1234)),
        (PAM_STDIN.as_bytes(), None),
    ];
    for (path, pid) in refused {
        assert_eq!(announce(&attached(), path, pid), None);
    }
    let connector = attached();
    let accepted = announce(&connector, PAM_STDIN.as_bytes(), Some(1234));
    assert_eq!(accepted.as_deref(), Some(PAM_STDIN));
    // A refused one leaves it; an empty one withdraws it.
    assert!(announce(&connector, b"/run/evil.sock", Some(1234)).is_some());
    assert_eq!(announce(&connector, b"", Some(1234)), None);

    let mut stranger = attached();
    stranger.is_descendant = |_, _| false;
    assert_eq!(announce(&stranger, PAM_STDIN.as_bytes(), Some(9999)), None);

    let mut other = CaptureConnector::new(
        "scratch-1",
        "disp",
        object(json!({"socket_path": PAM_SOCKET})),
    )
    .unwrap();
    other.is_descendant = |_, _| true;
    other.attach();
    assert_eq!(announce(&other, PAM_STDIN.as_bytes(), Some(1)), None);

    let fixed = "/run/admin-set.stdin.sock";
    let admin = build(json!({"socket_path": PAM_SOCKET, "stdin_socket_path": fixed})).unwrap();
    admin.attach();
    for path in [PAM_STDIN, ""] {
        assert_eq!(
            announce(&admin, path.as_bytes(), Some(1234)).as_deref(),
            Some(fixed)
        );
    }
}

#[tokio::test]
async fn keystrokes_are_forwarded_raw_and_reconnected() {
    let dir = short_dir();
    let stdin_path = socket_in(&dir, "i");
    let listener = UnixListener::bind(&stdin_path).unwrap();
    let connector = build(json!({
        "socket_path": socket_in(&dir, "c"), "stdin_socket_path": stdin_path,
    }))
    .unwrap();
    assert_eq!(connector.handle_input("h").await.len(), 0);
    let (mut peer, _) = listener.accept().await.unwrap();
    connector.handle_input("i").await;
    let mut got = [0; 2];
    peer.read_exact(&mut got).await.unwrap();
    assert_eq!(&got, b"hi");

    // A connection the peer has closed is replaced and the write repeated.
    let (dead, other_end) = UnixStream::pair().unwrap();
    drop(other_end);
    connector.set_writer(dead).await;
    connector.handle_input("retry").await;
    let (mut peer, _) = listener.accept().await.unwrap();
    let mut got = [0; 5];
    peer.read_exact(&mut got).await.unwrap();
    assert_eq!(&got, b"retry");
    connector.stop().await.unwrap();
    assert!(!connector.has_writer().await);
}

#[tokio::test]
async fn keystrokes_with_nowhere_to_go_are_dropped() {
    let connector = attached();
    assert_eq!(connector.handle_input("hi").await.len(), 0);
    let connector = build(json!({
        "socket_path": PAM_SOCKET, "stdin_socket_path": MISSING_DIR_SOCKET,
    }))
    .unwrap();
    assert_eq!(connector.handle_input("hi").await.len(), 0);
    assert!(!connector.has_writer().await);
}

#[tokio::test]
async fn a_keystroke_peer_that_does_not_read_is_given_up_on() {
    let dir = short_dir();
    let stdin_path = socket_in(&dir, "i");
    let _listener = UnixListener::bind(&stdin_path).unwrap();
    let connector = build(json!({
        "socket_path": socket_in(&dir, "c"),
        "stdin_socket_path": stdin_path,
        "connect_timeout_s": 0.05,
    }))
    .unwrap();
    soon(connector.handle_input(&"x".repeat(4 << 20))).await;
    assert!(!connector.has_writer().await);
}

/// An announced keystroke socket survives a change of anything else.
#[test]
fn stdin_paths_golden() {
    let golden: Value = serde_json::from_str(include_str!(
        "../../../../provide-uterm-ts/testdata/ptycapture_golden.json"
    ))
    .unwrap();
    let rows = golden["stdin_path"].as_array().unwrap();
    assert_eq!(rows.len(), 5);
    for steps in rows {
        let connector = attached();
        for step in steps.as_array().unwrap() {
            if let Some(path) = step["announce"].as_str() {
                push(&connector, CHANNEL_INPUT, path.as_bytes(), Some(1234));
                connector.poll_messages();
            } else {
                let mut config = object(json!({"socket_path": PAM_SOCKET}));
                config.extend(object(step["config"].clone()));
                assert!(connector.reconfigure(config).unwrap());
            }
            assert_eq!(
                json!(connector.stdin_path()),
                step["path"],
                "{step} of {steps}"
            );
        }
    }
}

#[test]
fn a_new_size_is_shown_and_another_socket_waits_for_a_restart() {
    let connector = attached();
    let change = |more: Value| {
        let mut config = object(json!({"socket_path": PAM_SOCKET}));
        config.extend(object(more));
        connector.reconfigure(config)
    };
    let sides = || (connector.size().cols(), connector.size().rows());
    assert!(change(json!({"cols": 132})).unwrap());
    assert_eq!(sides(), (132, 24));
    assert_eq!(kinds(&connector.poll_messages()), ["snapshot 132x24"]);
    assert_eq!(connector.poll_messages().len(), 0);
    // What the program says of its terminal is not undone by the same size.
    push(&connector, CHANNEL_GEOMETRY, &geometry(100, 40), None);
    assert_eq!(kinds(&connector.poll_messages()), ["snapshot 100x40"]);
    assert!(change(json!({"cols": 132, "rows": 24})).unwrap());
    assert_eq!(sides(), (100, 40));
    assert!(change(json!({"rows": 50})).unwrap());
    assert_eq!(sides(), (100, 50));

    for later in [
        json!({"socket_path": "/run/other.sock", "cols": 90}),
        json!({"socket_mode": 0o660, "cols": 90}),
    ] {
        assert!(!change(later).unwrap());
    }
    for refused in [
        json!({"cols": "wide", "rows": 60}),
        json!({"rows": 60, "connect_timeout_s": "soon"}),
        json!({"rows": 60, "bogus": 1}),
    ] {
        assert!(change(refused).is_err());
    }
    assert_eq!(sides(), (100, 50));
}
