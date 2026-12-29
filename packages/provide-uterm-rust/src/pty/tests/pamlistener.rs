// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

use std::os::unix::fs::PermissionsExt;
use std::sync::Arc;

use tokio::io::{AsyncReadExt, BufReader};
use tokio::sync::mpsc::{unbounded_channel, UnboundedReceiver};

use super::*;
use crate::pty::pamlistener::admit;

const ALICE: &[u8] = b"{\"event\":\"open\",\"username\":\"alice\",\"pid\":1}\n";

fn collector() -> (PamEventHandler, UnboundedReceiver<PamEvent>) {
    let (sender, receiver) = unbounded_channel();
    let handler: PamEventHandler = Arc::new(move |event| {
        let sender = sender.clone();
        Box::pin(async move {
            // The test may have seen enough and gone.
            let _ = sender.send(event);
        })
    });
    (handler, receiver)
}

/// The usernames of the events in `input`, read as one connection.
async fn names(input: &[u8]) -> Vec<String> {
    let mut names = Vec::new();
    read_events(BufReader::new(input), |event| {
        names.push(event.username);
        std::future::ready(())
    })
    .await;
    names
}

#[test]
fn relative_paths_are_refused() {
    assert_err(PamNotifyListener::new("relative.sock", None), "absolute");
}

#[tokio::test]
async fn events_arrive_in_order_on_an_owner_only_socket() {
    let dir = short_dir();
    let path = socket_in(&dir, "n");
    let listener = PamNotifyListener::new(&path, None).unwrap();
    let (handler, mut events) = collector();
    listener.start(handler.clone()).await.unwrap();
    assert_eq!(listener.socket_path(), path);
    let mode = std::fs::metadata(&path).unwrap().permissions().mode();
    assert_eq!(mode & 0o777, 0o600);
    assert_err(listener.start(handler).await, "already started");

    send(
        &path,
        b"{\"event\":\"open\",\"username\":\"a\",\"pid\":1}\n{\"event\":\"close\",\"username\":\"a\",\"pid\":1}\n",
    )
    .await;
    assert_eq!(soon(events.recv()).await.unwrap().event, PamEventKind::Open);
    assert_eq!(
        soon(events.recv()).await.unwrap().event,
        PamEventKind::Close
    );
    listener.stop().await.unwrap();
    listener.stop().await.unwrap();
    assert!(!std::fs::exists(&path).unwrap());
}

#[tokio::test]
async fn it_starts_again_after_a_stop() {
    let dir = short_dir();
    let path = socket_in(&dir, "n");
    let listener = PamNotifyListener::new(&path, None).unwrap();
    for _ in 0..2 {
        let (handler, mut events) = collector();
        listener.start(handler).await.unwrap();
        send(&path, ALICE).await;
        assert_eq!(soon(events.recv()).await.unwrap().username, "alice");
        listener.stop().await.unwrap();
    }
}

#[tokio::test]
async fn a_panicking_handler_does_not_end_the_connection() {
    let dir = short_dir();
    let path = socket_in(&dir, "n");
    let listener = PamNotifyListener::new(&path, None).unwrap();
    let (collect, mut events) = collector();
    let handler: PamEventHandler = Arc::new(move |event| {
        let collect = collect.clone();
        Box::pin(async move {
            assert_ne!(event.username, "bad", "boom");
            collect(event).await;
        })
    });
    listener.start(handler).await.unwrap();
    send(
        &path,
        b"{\"event\":\"open\",\"username\":\"bad\"}\n{\"event\":\"open\",\"username\":\"good\"}\n",
    )
    .await;
    assert_eq!(soon(events.recv()).await.unwrap().username, "good");
    listener.stop().await.unwrap();
}

#[test]
fn an_allowlist_admits_only_its_uids() {
    assert!(admit(Some(1000), None));
    assert!(admit(Some(1000), Some(&[0, 1000])));
    assert!(!admit(Some(1000), Some(&[0])));
    assert!(!admit(Some(1000), Some(&[])));
    assert!(admit(None, None));
    // Only where the platform never says is not knowing excused.
    assert_eq!(admit(None, Some(&[0])), !cfg!(target_os = "linux"));
}

#[tokio::test]
async fn a_peer_off_the_allowlist_is_cut_off_on_linux() {
    let dir = short_dir();
    let path = socket_in(&dir, "n");
    let listener = PamNotifyListener::new(&path, Some(vec![u32::MAX])).unwrap();
    let (handler, mut events) = collector();
    listener.start(handler).await.unwrap();
    let mut stream = UnixStream::connect(&path).await.unwrap();
    // May fail once the server has hung up.
    let _ = stream.write_all(ALICE).await;
    if cfg!(target_os = "linux") {
        let end = soon(stream.read(&mut [0; 1])).await;
        assert!(matches!(end, Ok(0) | Err(_)));
        assert!(events.try_recv().is_err());
    } else {
        assert_eq!(soon(events.recv()).await.unwrap().username, "alice");
    }
    listener.stop().await.unwrap();
}

#[tokio::test]
async fn a_stale_socket_is_replaced_and_a_file_is_not() {
    let dir = short_dir();
    let path = socket_in(&dir, "n");
    leave_stale_socket(&path);
    let listener = PamNotifyListener::new(&path, None).unwrap();
    listener.start(collector().0).await.unwrap();
    listener.stop().await.unwrap();

    std::fs::write(&path, "not a socket").unwrap();
    assert_err(listener.start(collector().0).await, "bind socket");
    assert_eq!(std::fs::read_to_string(&path).unwrap(), "not a socket");
}

#[tokio::test]
async fn a_failed_bind_is_reported() {
    let listener = PamNotifyListener::new(MISSING_DIR_SOCKET, None).unwrap();
    assert_err(listener.start(collector().0).await, "bind socket");
}

#[tokio::test]
async fn stopping_cuts_live_connections() {
    let dir = short_dir();
    let path = socket_in(&dir, "n");
    let listener = PamNotifyListener::new(&path, None).unwrap();
    let (handler, mut events) = collector();
    listener.start(handler).await.unwrap();
    let mut stream = UnixStream::connect(&path).await.unwrap();
    stream.write_all(ALICE).await.unwrap();
    soon(events.recv()).await.unwrap();
    soon(listener.stop()).await.unwrap();
    assert!(matches!(
        soon(stream.read(&mut [0; 1])).await,
        Ok(0) | Err(_)
    ));
}

#[tokio::test]
async fn an_unremovable_path_is_reported() {
    let dir = short_dir();
    let path = socket_in(&dir, "n");
    let listener = PamNotifyListener::new(&path, None).unwrap();
    listener.start(collector().0).await.unwrap();
    std::fs::remove_file(&path).unwrap();
    std::fs::create_dir(&path).unwrap();
    assert_err(listener.stop().await, "remove socket");
}

#[tokio::test]
async fn bad_lines_are_skipped() {
    let long = "A".repeat(NOTIFY_MAX_LINE * 2);
    let input = format!("{long}\nnot json\n[1]\n\n{{\"event\":\"open\",\"username\":\"z\"}}\n");
    assert_eq!(names(input.as_bytes()).await, ["z"]);
}

#[tokio::test]
async fn a_line_may_be_exactly_the_limit() {
    let mut line = br#"{"event":"open","username":"z"}"#.to_vec();
    line.resize(NOTIFY_MAX_LINE - 1, b' ');
    line.push(b'\n');
    assert_eq!(names(&line).await, ["z"]);
    line.insert(0, b' ');
    assert_eq!(names(&line).await.len(), 0);
}

#[tokio::test]
async fn a_flood_without_a_newline_ends_the_connection() {
    let mut input = vec![b'A'; NOTIFY_MAX_DISCARD + 1];
    input.push(b'\n');
    input.extend(ALICE);
    assert_eq!(names(&input).await.len(), 0);
}

#[tokio::test]
async fn the_last_line_needs_no_newline() {
    assert_eq!(names(ALICE.trim_ascii_end()).await, ["alice"]);
}

#[tokio::test(start_paused = true)]
async fn a_stalled_sender_is_dropped() {
    let (client, server) = tokio::io::duplex(64);
    let start = tokio::time::Instant::now();
    read_events(BufReader::new(server), |_| std::future::ready(())).await;
    assert_eq!(start.elapsed(), NOTIFY_READ_TIMEOUT);
    drop(client);
}

#[test]
fn an_open_event_carries_its_keys_and_start_time() {
    let event = parse_event(
        br#"{"event":"open","username":"a","ssh_auth_info":["publickey ssh-ed25519 AAAA","",7],"start_ticks":99}"#,
    )
    .unwrap();
    assert_eq!(event.ssh_auth_info.unwrap(), ["publickey ssh-ed25519 AAAA"]);
    assert_eq!(event.start_ticks, Some(99));
    // Python's int() raises on the infinity, ending the connection.
    let event = parse_event(br#"{"event":"open","username":"a","pid":1e999}"#).unwrap();
    assert_eq!((event.pid, event.start_ticks), (0, None));
}
