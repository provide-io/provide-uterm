// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

use std::os::unix::fs::{symlink, PermissionsExt};
use std::sync::Arc;

use tokio::io::AsyncReadExt;

use super::*;

async fn started(path: &str) -> CaptureSocket {
    let socket = CaptureSocket::new(path, SocketMode::OwnerOnly).unwrap();
    socket.start().await.unwrap();
    socket
}

async fn ingest(queue: &CaptureQueue, stream: &[u8]) {
    queue.ingest(stream, None).await;
}

#[tokio::test]
async fn frames_arrive_in_order() {
    let dir = short_dir();
    let path = socket_in(&dir, "c");
    let socket = started(&path).await;
    assert_eq!(socket.path(), path);
    assert_err(socket.start().await, "already started");
    let bytes = [
        frame(CHANNEL_STDOUT, b"hello world"),
        frame(CHANNEL_CONNECT, b"192.168.1.1:8080"),
        frame(CHANNEL_STDOUT, b""),
    ]
    .concat();
    send(&path, &bytes).await;
    for (channel, data) in [
        (CHANNEL_STDOUT, &b"hello world"[..]),
        (CHANNEL_CONNECT, b"192.168.1.1:8080"),
        (CHANNEL_STDOUT, b""),
    ] {
        let frame = soon(socket.read_frame()).await;
        assert_eq!((frame.channel, frame.data.as_slice()), (channel, data));
        let own_pid = i32::try_from(std::process::id()).unwrap();
        let expected = cfg!(target_os = "linux").then_some(own_pid);
        assert_eq!(frame.peer_pid, expected);
    }
    socket.stop().await.unwrap();
    assert!(!std::fs::exists(&path).unwrap());
    socket.stop().await.unwrap();
}

#[tokio::test]
async fn stopping_tolerates_a_missing_socket_but_not_a_directory() {
    let dir = short_dir();
    let path = socket_in(&dir, "c");
    let socket = started(&path).await;
    std::fs::remove_file(&path).unwrap();
    socket.stop().await.unwrap();

    socket.start().await.unwrap();
    std::fs::remove_file(&path).unwrap();
    std::fs::create_dir(&path).unwrap();
    assert_err(socket.stop().await, "remove socket");
}

#[tokio::test]
async fn stopping_cuts_live_connections() {
    let dir = short_dir();
    let path = socket_in(&dir, "c");
    let socket = started(&path).await;
    let mut stream = UnixStream::connect(&path).await.unwrap();
    stream.write_all(&frame(1, b"x")).await.unwrap();
    soon(socket.read_frame()).await;
    soon(socket.stop()).await.unwrap();
    assert!(matches!(
        soon(stream.read(&mut [0; 1])).await,
        Ok(0) | Err(_)
    ));
}

#[tokio::test]
async fn dropping_removes_the_socket() {
    let dir = short_dir();
    let path = socket_in(&dir, "c");
    drop(started(&path).await);
    assert!(!std::fs::exists(&path).unwrap());
}

#[tokio::test]
async fn bad_paths_are_refused() {
    let new = |path| CaptureSocket::new(path, SocketMode::OwnerOnly);
    assert_err(new("/tmp/ok\0bad.sock"), "null byte");
    assert_err(new("relative.sock"), "absolute");
    let socket = new(MISSING_DIR_SOCKET).unwrap();
    assert_err(socket.start().await, "bind socket");
}

#[tokio::test]
async fn permissions_are_the_modes() {
    let dir = short_dir();
    for (name, mode) in [
        ("a", SocketMode::OwnerOnly),
        ("b", SocketMode::OwnerAndGroup),
    ] {
        let path = socket_in(&dir, name);
        let socket = CaptureSocket::new(&path, mode).unwrap();
        socket.start().await.unwrap();
        let bits = std::fs::metadata(&path).unwrap().permissions().mode();
        assert_eq!(bits & 0o777, mode.bits());
    }
}

/// Why setting the mode after the bind leaves no window: a socket that does
/// not listen yet cannot be connected to, even by its owner.
#[tokio::test]
async fn a_bound_socket_refuses_connections_until_it_listens() {
    let dir = short_dir();
    let path = socket_in(&dir, "c");
    let socket = tokio::net::UnixSocket::new_stream().unwrap();
    socket.bind(&path).unwrap();
    let refused = UnixStream::connect(&path).await.unwrap_err();
    assert_eq!(refused.kind(), std::io::ErrorKind::ConnectionRefused);
    let _listener = socket.listen(1).unwrap();
    UnixStream::connect(&path).await.unwrap();
}

#[tokio::test]
async fn a_stale_socket_is_replaced() {
    let dir = short_dir();
    let path = socket_in(&dir, "c");
    leave_stale_socket(&path);
    let socket = started(&path).await;
    send(&path, &frame(1, b"back")).await;
    assert_eq!(soon(socket.read_frame()).await.data, b"back");
}

#[tokio::test]
async fn anything_but_a_stale_socket_is_left_alone() {
    let dir = short_dir();
    let start = |path: String| async move {
        let socket = CaptureSocket::new(&path, SocketMode::OwnerOnly).unwrap();
        assert_err(socket.start().await, "bind socket");
    };
    let file = socket_in(&dir, "file");
    std::fs::write(&file, "not a socket").unwrap();
    start(file.clone()).await;
    assert_eq!(std::fs::read_to_string(&file).unwrap(), "not a socket");

    let target = socket_in(&dir, "target");
    leave_stale_socket(&target);
    let link = socket_in(&dir, "link");
    symlink(&target, &link).unwrap();
    start(link.clone()).await;
    assert!(std::fs::symlink_metadata(&link).unwrap().is_symlink());
    assert!(std::fs::symlink_metadata(&target).is_ok());

    // One this user may not connect to does not say whether it is stale. Root
    // may connect to anything.
    if !rustix::process::geteuid().is_root() {
        std::fs::set_permissions(&target, PermissionsExt::from_mode(0o0)).unwrap();
        start(target.clone()).await;
        assert!(std::fs::symlink_metadata(&target).is_ok());
    }
}

#[tokio::test]
async fn a_live_socket_stays_its_servers() {
    let dir = short_dir();
    let path = socket_in(&dir, "c");
    let first = started(&path).await;
    let second = CaptureSocket::new(&path, SocketMode::OwnerOnly).unwrap();
    assert_err(second.start().await, "bind socket");
    send(&path, &frame(1, b"still mine")).await;
    assert_eq!(soon(first.read_frame()).await.data, b"still mine");
}

#[tokio::test]
async fn the_oldest_frame_goes_first() {
    let queue = CaptureQueue::with_limits(2, usize::MAX);
    let stream = [frame(1, b"a"), frame(1, b"b"), frame(1, b"c")].concat();
    ingest(&queue, &stream).await;
    assert_eq!(queue.len(), 2);
    assert_eq!(queue.try_pop().unwrap().data, b"b");
    assert_eq!(queue.try_pop().unwrap().data, b"c");
    assert!(queue.is_empty());
}

#[tokio::test]
async fn the_queue_is_bounded_in_bytes_too() {
    let queue = CaptureQueue::with_limits(100, 10);
    ingest(
        &queue,
        &[frame(1, b"12345"), frame(1, b"67890"), frame(1, b"x")].concat(),
    )
    .await;
    assert_eq!(queue.try_pop().unwrap().data, b"67890");
    // The newest is kept even when it alone is over.
    ingest(&queue, &frame(1, &[0; 50])).await;
    assert_eq!(queue.len(), 1);
    assert_eq!(queue.try_pop().unwrap().data.len(), 50);
}

#[tokio::test]
async fn an_oversized_frame_ends_the_stream_at_its_header() {
    let queue = CaptureQueue::default();
    let mut stream = vec![CHANNEL_STDOUT];
    stream.extend((MAX_FRAME_BYTES + 1).to_be_bytes());
    stream.push(0xAA);
    let mut reader = stream.as_slice();
    queue.ingest(&mut reader, None).await;
    assert!(queue.is_empty());
    assert_eq!(reader, [0xAA]);
}

#[tokio::test]
async fn a_frame_of_exactly_the_cap_is_accepted() {
    let queue = CaptureQueue::default();
    let size = usize::try_from(MAX_FRAME_BYTES).unwrap();
    ingest(&queue, &frame(1, &vec![b'x'; size])).await;
    assert_eq!(queue.try_pop().unwrap().data.len(), size);
}

#[tokio::test]
async fn a_frame_cut_short_is_dropped() {
    let queue = CaptureQueue::default();
    ingest(&queue, &[0x01, 0x00]).await;
    ingest(&queue, &frame(1, b"12345678")[..HEADER_SIZE + 3]).await;
    assert!(queue.is_empty());
}

#[tokio::test]
async fn waiting_for_a_frame_can_be_abandoned() {
    let queue = Arc::new(CaptureQueue::default());
    let wait = tokio::time::timeout(Duration::from_millis(10), queue.pop());
    assert!(wait.await.is_err());
    let waiting = tokio::spawn({
        let queue = Arc::clone(&queue);
        async move { queue.pop().await }
    });
    tokio::task::yield_now().await;
    queue.push(CaptureFrame::default());
    assert_eq!(soon(waiting).await.unwrap(), CaptureFrame::default());
}

#[test]
fn input_paths() {
    let longest = format!("/{}", "a".repeat(INPUT_MAX_LEN - 1));
    for good in ["/run/uterm-cap-1.stdin.sock", "", "/", &longest] {
        assert_eq!(parse_input_path(good.as_bytes()), Some(good));
    }
    let too_long = format!("{longest}a");
    for bad in [
        &b"/run/\xff\xfe.sock"[..],
        b"relative.sock",
        too_long.as_bytes(),
    ] {
        assert_eq!(parse_input_path(bad), None);
    }
}

#[test]
fn socket_modes() {
    use serde_json::json;
    assert_eq!(check_socket_mode(&json!(0o600)), Ok(SocketMode::OwnerOnly));
    assert_eq!(
        check_socket_mode(&json!(0o660)),
        Ok(SocketMode::OwnerAndGroup)
    );
    for (mode, shown) in [
        (0o666, "0o666"),
        (0o640, "0o640"),
        (0o2660, "0o2660"),
        (0, "0o0"),
        (-0o600, "-0o600"),
    ] {
        let err = check_socket_mode(&json!(mode)).unwrap_err().to_string();
        assert_eq!(
            err,
            format!("capture socket mode must be 0o600 or 0o660, got: {shown}")
        );
    }
    for value in [
        json!("0o660"),
        json!(432.5),
        json!(true),
        json!(null),
        json!([432]),
        json!(1e300),
    ] {
        assert_eq!(check_socket_mode(&value), Err(ConfigError::SocketModeType));
    }
}
