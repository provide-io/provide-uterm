// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Ports of the Go `pty` unit tests, with real children, terminals and
//! sockets.

mod capture;
mod captureconnector;
mod config;
mod connector;
mod golden;
mod pam;
mod pamlistener;
mod privilege;
mod security;
mod uidmap;
mod validate;

use std::future::Future;
use std::time::{Duration, Instant};

use serde_json::{Map, Value};
use tempfile::TempDir;
use tokio::io::AsyncWriteExt;
use tokio::net::UnixStream;

use super::*;

const MISSING_DIR_SOCKET: &str = "/nonexistent_dir_xyzzy_uterm/x.sock";
/// Longer than anything here should take, even on a busy machine.
const PATIENCE: Duration = Duration::from_secs(10);

/// A directory with a path short enough for a Unix socket on macOS.
fn short_dir() -> TempDir {
    tempfile::Builder::new()
        .prefix("ut")
        .tempdir_in("/tmp")
        .unwrap()
}

fn socket_in(dir: &TempDir, name: &str) -> String {
    dir.path().join(name).to_str().unwrap().into()
}

fn object(value: Value) -> Map<String, Value> {
    let Value::Object(map) = value else {
        panic!("object literal");
    };
    map
}

fn frame(channel: u8, data: &[u8]) -> Vec<u8> {
    let mut frame = vec![channel];
    frame.extend(u32::try_from(data.len()).unwrap().to_be_bytes());
    frame.extend(data);
    frame
}

/// Sends `bytes` over a connection of its own.
async fn send(path: &str, bytes: &[u8]) {
    let mut stream = UnixStream::connect(path).await.unwrap();
    stream.write_all(bytes).await.unwrap();
}

/// Leaves a socket nobody listens on, as a killed server does.
///
/// Nobody ever did: macOS lets a process that another test starts just then
/// inherit the socket, and it would go on listening.
fn leave_stale_socket(path: &str) {
    use rustix::net::{bind, socket, AddressFamily, SocketAddrUnix, SocketType};
    let bound = socket(AddressFamily::UNIX, SocketType::STREAM, None).unwrap();
    bind(&bound, &SocketAddrUnix::new(path).unwrap()).unwrap();
    assert!(std::fs::symlink_metadata(path).is_ok());
}

async fn soon<T>(future: impl Future<Output = T>) -> T {
    tokio::time::timeout(PATIENCE, future).await.unwrap()
}

/// Polls `probe` until it answers.
async fn until<T>(mut probe: impl FnMut() -> Option<T>) -> T {
    let deadline = Instant::now() + PATIENCE;
    loop {
        if let Some(found) = probe() {
            return found;
        }
        assert!(Instant::now() < deadline, "nothing happened in time");
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
}

fn kinds(frames: &[Frame]) -> Vec<String> {
    frames
        .iter()
        .map(|frame| match frame["type"].as_str().unwrap() {
            "snapshot" => format!("snapshot {}x{}", frame["cols"], frame["rows"]),
            kind => kind.into(),
        })
        .collect()
}

fn assert_err<T, E: std::fmt::Display>(result: Result<T, E>, want: &str) {
    match result {
        Ok(_) => panic!("no error, wanted {want:?}"),
        Err(err) => assert!(err.to_string().contains(want), "{err} lacks {want:?}"),
    }
}
