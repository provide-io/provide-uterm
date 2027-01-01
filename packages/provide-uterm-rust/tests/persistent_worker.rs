// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! A real PTY and private socket, with no hub required.
#![cfg(unix)]
// A failed setup or I/O operation must fail the test.
#![allow(clippy::expect_used)]
use provide_uterm::persistent_worker::{attach, WorkerOptions};
use std::os::unix::fs::PermissionsExt;
use std::time::Duration;
use tempfile::TempDir;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio_util::sync::CancellationToken;

fn fixture() -> (TempDir, WorkerOptions) {
    let dir = tempfile::tempdir().expect("worker test operation");
    std::fs::set_permissions(dir.path(), std::fs::Permissions::from_mode(0o700))
        .expect("worker test operation");
    let socket = dir.path().join("worker.sock");
    let script =
        r#"printf 'before'; read -r line; printf '\033[2J\033[Hafter:%s' "$line"; read -r line"#;
    (
        dir,
        WorkerOptions {
            id: "demo-1".into(),
            socket,
            command: vec!["/bin/sh".into(), "-c".into(), script.into()],
            server: None,
            token: None,
        },
    )
}

#[test]
fn private_directory_and_identity() {
    let (dir, mut options) = fixture();
    options.validate().expect("worker test operation");
    for bad in ["", ".", "../wrong", "a b", "/", "x?"] {
        options.id = bad.into();
        assert!(options.validate().is_err());
    }
    options.id = "ok".into();
    std::fs::set_permissions(dir.path(), std::fs::Permissions::from_mode(0o755))
        .expect("worker test operation");
    assert!(options.validate().is_err());
}

#[tokio::test]
async fn existing_file_is_preserved() {
    let (_dir, options) = fixture();
    let path = options.socket.clone();
    std::fs::write(&path, b"keep").expect("worker test operation");
    assert!(attach(&path).await.is_err());
    assert!(options.run(CancellationToken::new()).await.is_err());
    assert_eq!(std::fs::read(path).expect("worker test operation"), b"keep");
}

async fn until(stream: &mut tokio::net::UnixStream, needle: &str) -> String {
    let mut out = Vec::new();
    while !String::from_utf8_lossy(&out).contains(needle) {
        let n = stream
            .read_buf(&mut out)
            .await
            .expect("worker test operation");
        assert!(n > 0 && out.len() < 65536);
    }
    String::from_utf8(out).expect("worker test operation")
}

#[tokio::test]
async fn detached_program_keeps_its_emulated_screen() {
    tokio::time::timeout(Duration::from_secs(8), async {
        let (_dir, options) = fixture();
        let path = options.socket.clone();
        let stop = CancellationToken::new();
        let task = tokio::spawn(options.run(stop.clone()));
        while !path.exists() {
            assert!(!task.is_finished());
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        let mut first = attach(&path).await.expect("worker test operation");
        until(&mut first, "before").await;
        first
            .write_all(b"hello\n")
            .await
            .expect("worker test operation");
        until(&mut first, "after:hello").await;
        drop(first);
        let mut second = loop {
            let mut s = attach(&path).await.expect("worker test operation");
            let mut b = [0];
            if s.read(&mut b).await.expect("worker test operation") > 0 {
                break s;
            }
            tokio::task::yield_now().await;
        };
        assert!(!until(&mut second, "after:hello").await.contains("before"));
        stop.cancel();
        task.await
            .expect("worker test operation")
            .expect("worker test operation");
        assert!(!path.exists());
    })
    .await
    .expect("worker test operation");
}

#[test]
fn server_and_token_limits() {
    let (_dir, mut options) = fixture();
    options.token = Some("fixture".into());
    assert!(options.validate().is_err());
    for invalid in [
        "ftp://example.org",
        "https://",
        "http://host:0",
        "ws://user@host",
        "ws://host?",
        "ws://host#",
    ] {
        options.server = Some(invalid.into());
        assert!(options.validate().is_err());
    }
    options.server = Some("wss://example.org".into());
    for token in ["", "two words", "x\n", "λ", &"x".repeat(8193)] {
        options.token = Some(token.into());
        assert!(options.validate().is_err());
    }
    options.token = Some("x".repeat(8192));
    assert!(options.validate().is_ok());
}

#[tokio::test]
async fn last_output_precedes_eof() -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
    let (_dir, mut options) = fixture();
    options.command[2] = "printf ready; read -r line; printf finished".into();
    let path = options.socket.clone();
    let run = tokio::spawn(options.run(CancellationToken::new()));
    tokio::time::timeout(Duration::from_secs(8), async {
        while !path.exists() {
            assert!(!run.is_finished());
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        let mut stream = attach(&path).await?;
        until(&mut stream, "ready").await;
        stream.write_all(b"stop\n").await?;
        let mut out = String::new();
        stream.read_to_string(&mut out).await?;
        assert!(out.ends_with("finished"));
        run.await?
    })
    .await?
}

#[tokio::test]
async fn only_recover_a_dead_workers_socket() {
    use std::os::unix::net::UnixListener;
    let (_dir, mut options) = fixture();
    options.command = vec!["/usr/bin/true".into()];
    let path = options.socket.clone();
    let listener = UnixListener::bind(&path).expect("bind");
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600)).expect("chmod");
    let marker = path.with_file_name(format!(
        "worker.sock.uterm-v1-2147483647-{}",
        "a".repeat(32)
    ));
    std::fs::hard_link(&path, &marker).expect("mark");
    let (_other, mut collision) = fixture();
    collision.socket = path.clone();
    collision.command = vec!["/usr/bin/true".into()];
    assert!(collision.run(CancellationToken::new()).await.is_err());
    assert!(path.exists() && marker.exists());
    drop(listener);
    options
        .run(CancellationToken::new())
        .await
        .expect("reclaim");
    assert!(!path.exists() && !marker.exists());
}
