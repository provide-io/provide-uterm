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
            cols: 80,
            rows: 24,
            foreground: None,
            background: None,
            cwd: None,
            env: std::collections::BTreeMap::new(),
            remote_filter: None,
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

#[tokio::test]
async fn host_controls_while_locally_attached() {
    tokio::time::timeout(Duration::from_secs(10),async {
        let (dir,mut options)=fixture();
        options.cols=97;
        options.rows=31;
        options.cwd=Some(dir.path().into());
        options.env.insert("DEMO_LABEL".into(),"private".into());
        options.remote_filter=Some(std::sync::Arc::new(|s|s.replace("private","public")));
        options.command[2]=r#"printf '%s:' "$DEMO_LABEL"; stty size; read -r line; printf 'host:%s:' "$line"; stty size; read -r line; stty size; read -r line"#.into();
        let path=options.socket.clone();
        let handle=options.start().await.expect("start");
        assert!(!handle.attached());
        let mut client=attach(&path).await.expect("attach");
        until(&mut client,"31 97").await;
        assert!(handle.attached());
        assert!(handle.snapshot().screen.contains("private"));
        let remote=handle.remote_snapshot().expect("snapshot");
        assert!(!format!("{remote:?}").contains("private"));
        assert!(remote["screen"].as_str().expect("text").contains("public"));
        handle.resize(90,28).await.expect("resize");
        handle.send("ok\n").await.expect("type");
        until(&mut client,"host:ok:28 90").await;
        let frame=provide_uterm::persistent_worker::resize_frame(101,32).expect("frame");
        for byte in frame {client.write_all(&[byte]).await.expect("resize");}
        client.write_all(b"\n").await.expect("local");
        until(&mut client,"32 101").await;
        drop(client);
        while handle.attached(){tokio::task::yield_now().await;}
        handle.shutdown();
        assert!(handle.send("late").await.is_err());
        handle.wait().await.expect("wait");
        assert!(!path.exists());
    }).await.expect("deadline");
}

#[test]
fn host_rejects_invalid_process_options_before_spawn() {
    use provide_uterm::persistent_worker::resize_frame;
    let (_dir, good) = fixture();
    let mut options = WorkerOptions::new(good.id, good.socket, good.command);
    assert!(options.validate().is_ok());
    for (cols, rows) in [(0, 20), (80, 0), (513, 24), (80, 257)] {
        options.cols = cols;
        options.rows = rows;
        assert!(options.validate().is_err());
        assert!(resize_frame(cols, rows).is_err());
    }
    options.cols = 512;
    options.rows = 256;
    assert!(options.validate().is_ok());
    options.cwd = Some("relative".into());
    assert!(options.validate().is_err());
    options.cwd = None;
    for (key, value) in [
        ("", "ok"),
        ("2ND", "ok"),
        ("not-valid", "ok"),
        ("OK", "bad\0value"),
    ] {
        options.env = std::collections::BTreeMap::from([(key.into(), value.into())]);
        assert!(options.validate().is_err());
    }
}

#[test]
fn fragmented_overlay_owns_the_entire_read() {
    let mut client = provide_uterm::persistent_worker::Attachment::default();
    let mut display = Vec::new();
    for byte in b"a\x1d\x1d\x1dP\0\0\0\x07\0P\0\x07Choose?" {
        display.extend(client.display(&[*byte]).expect("fragment"));
    }
    assert!(display.starts_with(b"a\x1d"));
    assert!(display.windows(7).any(|w| w == b"Choose?"));
    assert_eq!(client.response(&[0xc3]), Some(vec![]));
    assert_eq!(
        client.response(&[0xa9, b'x']),
        Some(b"\x1dK\0\0\0\x07\x02\xc3\xa9".to_vec())
    );
    assert_eq!(client.response(b"a"), Some(vec![]));
    assert_eq!(client.display(b"\x1dE\0\0\0\x07new").expect("end"), b"new");
    assert_eq!(client.response(b"a"), None);
}

#[tokio::test]
async fn local_prompt_isolates_keys_and_releases_after_disconnect() {
    tokio::time::timeout(Duration::from_secs(10), async {
        let (_dir, options) = fixture();
        let path = options.socket.clone();
        let host = options.start().await.expect("worker");
        let mut client = attach(&path).await.expect("viewer");
        until(&mut client, "before").await;
        let answer = host.prompt("Pick?", Duration::from_secs(5));
        let viewer = async {
            until(&mut client, "Pick?").await;
            client
                .write_all(b"ignore\n\x1dK\0\0\0\x01\x01y")
                .await
                .expect("reply");
        };
        let (key, ()) = tokio::join!(answer, viewer);
        assert_eq!(key.expect("key"), Some('y'));
        host.send_bytes(b"real\n").await.expect("host");
        until(&mut client, "after:real").await;
        let answer = host.prompt("Again?", Duration::from_secs(5));
        let viewer = async move {
            until(&mut client, "Again?").await;
            drop(client);
        };
        let (key, ()) = tokio::join!(answer, viewer);
        assert_eq!(key.expect("cancelled"), None);
        host.shutdown();
        host.wait().await.expect("wait");
    })
    .await
    .expect("timeout");
}
