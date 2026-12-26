// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! PTY capture and the share loop (the Go port's `ptycapture_test.go` and
//! `share_more_test.go`).
#![cfg(unix)]
// Reason: a test asserts by panicking, in its helpers as in its test functions.
#![allow(clippy::expect_used, clippy::panic)]

mod tunnelclient_support;

use std::fs::{File, OpenOptions};
use std::io::{Read, Write};
use std::sync::mpsc;
use std::time::Duration;

use provide_uterm::tunnelclient::*;
use rustix::pty::{grantpt, openpt, ptsname, unlockpt, OpenptFlags};
use rustix::termios::{tcgetattr, tcsetwinsize, LocalModes, Winsize};
use tokio_tungstenite::tungstenite::Message;
use tunnelclient_support::*;

fn command(parts: &[&str]) -> Vec<String> {
    parts.iter().map(|&s| s.to_owned()).collect()
}

/// Reads on a thread until `needle` shows up; returns all that was read.
fn read_until(mut reader: Box<dyn Read + Send>, needle: &'static [u8]) -> Vec<u8> {
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        let mut seen = Vec::new();
        let mut buf = [0u8; 256];
        while !seen.windows(needle.len()).any(|w| w == needle) {
            match reader.read(&mut buf) {
                Ok(n) if n > 0 => seen.extend_from_slice(&buf[..n]),
                _ => break,
            }
        }
        let _ = tx.send(seen);
    });
    let seen = rx.recv_timeout(WAIT).expect("output");
    assert!(
        seen.windows(needle.len()).any(|w| w == needle),
        "{:?}",
        String::from_utf8_lossy(&seen)
    );
    seen
}

#[test]
fn spawned_output_and_close() {
    let pty =
        SpawnedPty::spawn(&command(&["sh", "-c", "echo hi; pwd -P; sleep 30"])).expect("spawn");
    // `pwd -P` and a canonical path: a shell's plain `pwd` echoes an inherited
    // `$PWD`, which names a symlink when the checkout is reached through one.
    let cwd = std::env::current_dir()
        .and_then(std::fs::canonicalize)
        .expect("cwd");
    let seen = read_until(pty.reader().expect("reader"), b"provide-uterm-rust\r\n");
    let seen = String::from_utf8_lossy(&seen);
    assert!(seen.starts_with("hi"), "{seen}");
    assert!(seen.contains(&*cwd.to_string_lossy()), "{seen}");
    assert_eq!(pty.program(), "sh");
    assert!(!pty.closed());
    pty.close().expect("close");
    assert!(pty.closed());
    pty.close().expect("repeat");
    pty.resize(100, 40).expect("no-op once closed");
    assert_eq!(pty.term_size(), DEFAULT_TERM_SIZE);
    assert!(pty.reader().is_err());
    assert!(pty.writer().expect("writer").write_all(b"x").is_err());
}

/// macOS drops it 0.6 s after the end, unless somebody has the terminal open.
#[test]
fn the_last_output_waits_for_its_reader() {
    let pty = SpawnedPty::spawn(&command(&["echo", "bye"])).expect("spawn");
    std::thread::sleep(std::time::Duration::from_millis(1500));
    let mut reader = pty.reader().expect("reader");
    let mut seen = Vec::new();
    // Linux ends a terminal with an error.
    let _ = reader.read_to_end(&mut seen);
    assert_eq!(String::from_utf8_lossy(&seen), "bye\r\n");
    pty.close().expect("close");
}

/// On macOS a program is not gone before its output is read.
#[test]
fn closing_does_not_wait_for_a_reader() {
    for script in ["echo unread; exec sleep 30", "echo unread"] {
        let pty = SpawnedPty::spawn(&command(&["sh", "-c", script])).expect("spawn");
        std::thread::sleep(std::time::Duration::from_millis(300));
        let (tx, rx) = mpsc::channel();
        std::thread::spawn(move || tx.send(pty.close()));
        rx.recv_timeout(WAIT).expect("closed").expect("close");
    }
}

#[test]
fn spawned_write_resize_and_default_shell() {
    let cat = SpawnedPty::spawn(&command(&["cat"])).expect("spawn");
    cat.writer()
        .expect("writer")
        .write_all(b"ping\n")
        .expect("write");
    read_until(cat.reader().expect("reader"), b"ping");
    cat.resize(120, 45).expect("resize");
    assert_eq!(cat.term_size(), (120, 45));
    drop(cat);

    let shell = SpawnedPty::spawn(&[]).expect("default shell");
    assert!(!shell.program().is_empty());
    shell.close().expect("close");
}

#[test]
fn closing_never_runs_a_half_typed_line() {
    let dir = tempfile::tempdir().expect("tempdir");
    let marker = dir.path().join("ran");
    let shell = SpawnedPty::spawn(&command(&["sh", "-i"])).expect("spawn");
    let line = format!("touch {}", marker.display());
    shell
        .writer()
        .expect("writer")
        .write_all(line.as_bytes())
        .expect("write");
    read_until(shell.reader().expect("reader"), b"ran");
    shell.close().expect("close");
    assert!(!marker.exists());
}

#[test]
fn bad_commands() {
    for bad in [
        command(&["/nonexistent/definitely-not-a-binary"]),
        command(&[""]),
        command(&["echo", "a\0b"]),
    ] {
        assert!(SpawnedPty::spawn(&bad).is_err(), "{bad:?}");
    }
}

/// A PTY pair made without the code under test.
fn pty_pair() -> (File, File) {
    let master = openpt(OpenptFlags::RDWR | OpenptFlags::NOCTTY).expect("openpt");
    grantpt(&master).expect("grantpt");
    unlockpt(&master).expect("unlockpt");
    let name = ptsname(&master, Vec::new()).expect("ptsname");
    let slave = OpenOptions::new()
        .read(true)
        .write(true)
        .open(name.to_str().expect("utf-8"))
        .expect("slave");
    (File::from(master), slave)
}

#[test]
fn tty_raw_mode_is_entered_and_restored() {
    let (mut master, slave) = pty_pair();
    let size = Winsize {
        ws_col: 90,
        ws_row: 30,
        ws_xpixel: 0,
        ws_ypixel: 0,
    };
    tcsetwinsize(&slave, size).expect("winsize");
    let probe = slave.try_clone().expect("clone");
    let proxy = TtyProxy::with_files(slave.try_clone().expect("clone"), slave);
    assert!(!proxy.active());
    assert_eq!(proxy.start().expect("start"), (90, 30));
    assert!(proxy.active());
    let raw = tcgetattr(&probe).expect("attr").local_modes;
    assert!(!raw.intersects(LocalModes::ICANON | LocalModes::ECHO));
    master.write_all(b"keys").expect("type");
    let mut got = [0u8; 4];
    proxy
        .reader()
        .expect("reader")
        .read_exact(&mut got)
        .expect("read");
    assert_eq!(&got, b"keys");
    proxy
        .writer()
        .expect("writer")
        .write_all(b"out")
        .expect("echo");
    read_until(Box::new(master.try_clone().expect("clone")), b"out");
    // Restoring flushes pending input, so the output is drained first.
    proxy.close().expect("restore");
    assert!(!proxy.active());
    let cooked = tcgetattr(&probe).expect("attr").local_modes;
    assert!(cooked.contains(LocalModes::ICANON | LocalModes::ECHO));
    proxy.close().expect("repeat");
}

/// In raw mode it is a key like any other, which nobody else acts on.
#[tokio::test]
async fn ctrl_c_ends_the_sharing_of_the_own_terminal() {
    let (mut master, slave) = pty_pair();
    let proxy = TtyProxy::with_files(slave.try_clone().expect("clone"), slave);
    proxy.start().expect("start");
    let (client, mut peer) = connected("").await;
    let bridge = tokio::spawn(async move {
        let result = bridge_share(&client, &proxy, std::future::pending()).await;
        proxy.close().expect("close");
        result
    });
    master.write_all(b"typed").expect("type");
    assert_eq!(peer.frame().await.payload, b"typed");
    let shown = encode_frame(CHANNEL_DATA, b"seen", FLAG_DATA);
    peer.send_bytes(shown).await;
    let master = tokio::task::spawn_blocking(move || {
        read_until(Box::new(master.try_clone().expect("clone")), b"seen");
        master
    });
    let mut master = within(master).await.expect("join");
    // What was typed before it is still shared, and nothing after it.
    master.write_all(b"last\x03not").expect("type");
    assert_eq!(peer.frame().await.payload, b"last");
    assert!(peer.frame().await.is_eof());
    within(bridge).await.expect("join").expect("bridge");
}

/// Also when the server takes nothing any more: nobody types blindly until it
/// does.
#[tokio::test]
async fn ctrl_c_is_heard_while_nobody_takes_what_was_typed() {
    let (mut master, slave) = pty_pair();
    let proxy = TtyProxy::with_files(slave.try_clone().expect("clone"), slave);
    proxy.start().expect("start");
    let (client, _peer) = connected("").await;
    let much = vec![b'x'; 1 << 16];
    let filling = async { while client.send_data(&much, CHANNEL_DATA).await.is_ok() {} };
    let filled = tokio::time::timeout(Duration::from_secs(1), filling).await;
    assert!(filled.is_err());
    let bridge = tokio::spawn(async move {
        let result = bridge_share(&client, &proxy, std::future::pending()).await;
        client.close().await;
        proxy.close().expect("close");
        result
    });
    for _ in 0..500 {
        master.write_all(b"k").expect("type");
        tokio::time::sleep(Duration::from_millis(1)).await;
    }
    let began = std::time::Instant::now();
    master.write_all(b"\x03").expect("type");
    within(bridge).await.expect("join").expect("bridge");
    assert!(began.elapsed() < Duration::from_secs(4));
}

#[test]
fn tty_proxy_needs_a_terminal() {
    let file = tempfile::tempfile().expect("tempfile");
    let proxy = TtyProxy::with_files(file.try_clone().expect("clone"), file);
    assert!(matches!(proxy.start(), Err(PtyError::NotATty)));
    assert!(!proxy.active());
    assert_eq!(proxy.term_size(), DEFAULT_TERM_SIZE);
    assert!(TtyProxy::new().is_ok());
}

#[tokio::test]
async fn share_bridges_output_and_input_until_the_child_exits() {
    let (client, mut peer) = connected("").await;
    // Echoes one line of input, then exits.
    let pty = SpawnedPty::spawn(&command(&["sh", "-c", "echo ready; read x; echo got-$x"]))
        .expect("spawn");
    let bridge = tokio::spawn(async move {
        let result = bridge_share(&client, &pty, std::future::pending()).await;
        pty.close().expect("close");
        result
    });
    let mut output = Vec::new();
    let mut sent = false;
    loop {
        let frame = peer.frame().await;
        assert_eq!(frame.channel, CHANNEL_DATA);
        if frame.is_eof() {
            break;
        }
        output.extend(frame.payload);
        if !sent && output.windows(5).any(|w| w == b"ready") {
            let typed = encode_frame(CHANNEL_DATA, b"typed\n", FLAG_DATA);
            peer.send_bytes(typed).await;
            sent = true;
        }
    }
    let output = String::from_utf8_lossy(&output);
    assert!(output.contains("got-typed"), "{output}");
    within(bridge).await.expect("join").expect("bridge");
}

#[tokio::test]
async fn share_ends_on_shutdown_an_empty_message_or_a_lost_tunnel() {
    for how in ["shutdown", "empty", "lost"] {
        let (client, mut peer) = connected("").await;
        let pty = SpawnedPty::spawn(&command(&["sleep", "30"])).expect("spawn");
        let (stop, stopped) = tokio::sync::oneshot::channel::<()>();
        let bridge = tokio::spawn(async move {
            let shutdown = async {
                let _ = stopped.await;
            };
            let result = bridge_share(&client, &pty, shutdown).await;
            pty.close().expect("close");
            result
        });
        match how {
            "shutdown" => {
                let _ = stop.send(());
                assert!(peer.frame().await.is_eof());
                within(bridge).await.expect("join").expect("bridge");
            }
            "empty" => {
                peer.send(Message::text("")).await;
                let ended = within(bridge).await.expect("join");
                assert!(matches!(ended, Err(ShareError::Lost(_))), "{ended:?}");
                drop(stop);
            }
            _ => {
                drop(peer);
                let ended = within(bridge).await.expect("join");
                assert!(matches!(ended, Err(ShareError::Lost(_))), "{ended:?}");
                drop(stop);
            }
        }
    }
}
