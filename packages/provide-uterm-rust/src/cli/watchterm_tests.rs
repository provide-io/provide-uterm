// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

use std::fs::File;
use std::io::{Read as _, Write as _};
use std::time::Duration;

use futures_util::{SinkExt as _, StreamExt as _};
use rustix::fs::OFlags;
use rustix::pty::{grantpt, openpt, ptsname, unlockpt, OpenptFlags};
use rustix::termios::{tcgetattr, tcsetwinsize, LocalModes, Winsize};
use serde_json::json;
use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
use tokio::net::TcpListener;
use tokio::sync::mpsc;
use tokio_tungstenite::accept_hdr_async;
use tokio_tungstenite::tungstenite::handshake::server::{Request, Response};
use tokio_tungstenite::tungstenite::protocol::CloseFrame;
use tokio_tungstenite::tungstenite::Message;
use tokio_util::sync::CancellationToken;

use super::{parse_keys, read_frames, watch, watch_on, Event, WsConnectError};
use crate::cli::watchmodel::{Key, Layout};
use crate::cli::CliError;
use crate::client::DEFAULT_WS_MESSAGE_BYTES;
use crate::controlchannel::encode_control_frame;
use crate::tunnelclient::TtyProxy;

const WAIT: Duration = Duration::from_secs(10);

fn request(url: &str) -> String {
    let frame =
        json!({"_channel": "http", "type": "http_req", "id": "1", "method": "GET", "url": url});
    encode_control_frame(frame.as_object().expect("object"))
}

/// A server that sends `messages` to its one client and then waits for it to
/// leave, or leaves. Returns its URL and the client's Authorization header.
async fn server(messages: Vec<Message>, stay: bool) -> (String, mpsc::Receiver<Option<String>>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
    let url = format!(
        "ws://{}/ws/browser/t/term",
        listener.local_addr().expect("address")
    );
    let (sender, receiver) = mpsc::channel(1);
    tokio::spawn(async move {
        let (stream, _) = listener.accept().await.expect("accept");
        let mut authorization = None;
        let mut socket = accept_hdr_async(stream, |request: &Request, response: Response| {
            let header = request.headers().get("authorization");
            authorization = header.map(|v| v.to_str().expect("text").to_owned());
            Ok(response)
        })
        .await
        .expect("handshake");
        sender.send(authorization).await.expect("test");
        for message in messages {
            socket.send(message).await.expect("send");
        }
        if stay {
            while let Some(Ok(_)) = socket.next().await {}
        } else {
            socket.close(None).await.expect("close");
        }
    });
    (url, receiver)
}

/// The token is for the server it was given for.
#[tokio::test]
async fn nobody_is_followed_elsewhere() {
    let elsewhere = TcpListener::bind("127.0.0.1:0").await.expect("bind");
    let there = elsewhere.local_addr().expect("address");
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
    let url = format!("ws://{}/t", listener.local_addr().expect("address"));
    tokio::spawn(async move {
        let (mut stream, _) = listener.accept().await.expect("accept");
        let mut request = [0; 4096];
        let read = stream.read(&mut request).await.expect("a request");
        assert!(read > 0);
        let answer = format!(
            "HTTP/1.1 302 Found\r\nLocation: http://{there}/t\r\nContent-Length: 0\r\n\r\n"
        );
        let answered = stream.write_all(answer.as_bytes()).await;
        answered.expect("answered");
    });
    let (sender, _events) = mpsc::channel(1);
    let read = tokio::time::timeout(
        WAIT,
        read_frames(&url, "secret", DEFAULT_WS_MESSAGE_BYTES, sender),
    )
    .await;
    let refused = read.expect("in time").expect_err("no socket");
    let why = "HTTP 302".to_owned();
    assert_eq!(refused, WsConnectError::Refused { status: 302, why });
    let nobody = tokio::time::timeout(Duration::from_millis(100), elsewhere.accept()).await;
    assert!(nobody.is_err(), "somebody came");
}

#[tokio::test]
async fn watch_applies_the_requested_message_limit() {
    let (url, _authorization) = server(vec![Message::Text("hello".into())], true).await;
    let (sender, _events) = mpsc::channel(8);
    let result = tokio::time::timeout(WAIT, read_frames(&url, "", 4, sender)).await;
    assert!(matches!(result, Ok(Err(WsConnectError::Failed(_)))));
}

#[tokio::test]
async fn frames_are_delivered_until_the_server_leaves() {
    let messages = vec![
        Message::binary(vec![1, 2]),
        Message::Ping("x".into()),
        Message::text(format!("output{}{}", request("/a"), request("/b"))),
    ];
    let (url, mut authorization) = server(messages, false).await;
    let (sender, mut events) = mpsc::channel(8);
    let read = tokio::time::timeout(
        WAIT,
        read_frames(&url, "secret", DEFAULT_WS_MESSAGE_BYTES, sender),
    )
    .await;
    assert_eq!(read.expect("in time"), Ok(String::new()));
    let bearer = authorization.recv().await.flatten();
    assert_eq!(bearer.as_deref(), Some("Bearer secret"));
    assert_eq!(events.recv().await, Some(Event::Connected));
    for want in ["/a", "/b"] {
        match events.recv().await {
            Some(Event::Frame(frame)) => assert_eq!(frame["url"], want),
            other => panic!("{other:?}"),
        }
    }
    assert_eq!(events.recv().await, None);
}

/// A server that went without a word is not shown as connected for ever.
#[tokio::test]
async fn a_server_that_does_not_answer_is_gone() {
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
    let url = format!("ws://{}/t", listener.local_addr().expect("address"));
    let (sender, mut events) = mpsc::channel(8);
    let silent = async {
        let (stream, _) = listener.accept().await.expect("accept");
        let _socket = tokio_tungstenite::accept_async(stream).await.expect("open");
        assert_eq!(events.recv().await, Some(Event::Connected));
        tokio::time::pause();
        tokio::time::sleep(Duration::from_secs(41)).await;
        tokio::time::resume();
        std::future::pending::<()>().await;
    };
    let read = tokio::select! {
        read = read_frames(&url, "", DEFAULT_WS_MESSAGE_BYTES, sender) => read,
        () = silent => unreachable!(),
    };
    let why = WsConnectError::Failed("IO error: keepalive ping timeout".to_owned());
    assert_eq!(read, Err(why));
}

#[tokio::test]
async fn it_is_told_why_the_server_closed() {
    let close = CloseFrame {
        code: 4401.into(),
        reason: "your sign-in\u{1b}[2J has ended".into(),
    };
    let (url, _authorization) = server(vec![Message::Close(Some(close))], true).await;
    let (sender, _events) = mpsc::channel(8);
    let read = tokio::time::timeout(
        WAIT,
        read_frames(&url, "secret", DEFAULT_WS_MESSAGE_BYTES, sender),
    )
    .await;
    let why = read.expect("in time").expect("a reason");
    assert_eq!(why, "your sign-in[2J has ended");
}

#[tokio::test]
async fn a_server_that_is_not_there_is_an_error_without_the_token() {
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
    let address = listener.local_addr().expect("address");
    drop(listener);
    let (sender, _events) = mpsc::channel(8);
    let url = format!("ws://{address}/");
    let error = read_frames(&url, "secret", DEFAULT_WS_MESSAGE_BYTES, sender.clone()).await;
    assert!(!error.expect_err("refused").to_string().contains("secret"));
    let error = read_frames(&url, "sec\nret", DEFAULT_WS_MESSAGE_BYTES, sender).await;
    let error = error.expect_err("not a header").to_string();
    assert!(!error.contains("ret"), "{error}");
}

#[tokio::test]
async fn an_unusable_url_and_an_unusable_terminal_are_refused_first() {
    let shutdown = CancellationToken::new();
    let watched = watch(
        "t".to_owned(),
        "ftp://x/",
        Layout::Modal,
        "",
        DEFAULT_WS_MESSAGE_BYTES,
        &shutdown,
    )
    .await;
    assert!(matches!(watched, Err(CliError::Failed(_))), "{watched:?}");
}

#[test]
fn keys_are_told_from_the_sequences_around_them() {
    use Key::{Down, Enter, Escape, Filter, Layout, Quit, Up};
    for (input, want) in [
        (&b"lfkjq"[..], &[Layout, Filter, Up, Down, Quit][..]),
        (b"\x03\r\n", &[Quit, Enter, Enter]),
        (b"\x1b[A\x1b[B\x1bOA\x1bOBj", &[Up, Down, Up, Down, Down]),
        (b"\x1b", &[Escape]),
        (b"\x1b\x1b", &[Escape, Escape]),
        // A mouse report, a function key, a modified arrow: not theirs, and
        // no part of them is a key.
        (b"\x1b[<0;1;1M\x1b[17~\x1b[1;5Aj", &[Down]),
        (b"\x1b[", &[]),
        (b"\x1b[12", &[]),
        (b"xyz\xff\x00", &[]),
        (b"", &[]),
    ] {
        assert_eq!(parse_keys(input), want, "{input:?}");
    }
}

fn terminal(cols: u16, rows: u16) -> (File, File) {
    let master = openpt(OpenptFlags::RDWR | OpenptFlags::NOCTTY).expect("openpt");
    grantpt(&master).expect("grantpt");
    unlockpt(&master).expect("unlockpt");
    let name = ptsname(&master, Vec::new()).expect("ptsname");
    let mode = rustix::fs::Mode::empty();
    let slave = rustix::fs::open(&name, OFlags::RDWR | OFlags::NOCTTY, mode).expect("slave");
    let size = Winsize {
        ws_col: cols,
        ws_row: rows,
        ws_xpixel: 0,
        ws_ypixel: 0,
    };
    tcsetwinsize(&slave, size).expect("winsize");
    (File::from(master), File::from(slave))
}

/// Reads what is drawn until `text` was.
fn read_until(master: &mut File, seen: &mut String, text: &str) {
    let mut buffer = [0u8; 4096];
    while !seen.contains(text) {
        let read = master.read(&mut buffer).expect("read");
        assert!(read > 0, "ended before {text:?}");
        seen.push_str(&String::from_utf8_lossy(&buffer[..read]));
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_tunnel_is_watched_on_a_terminal_that_is_put_back_after() {
    let (url, _authorization) = server(vec![Message::text(request("/live"))], true).await;
    let (mut master, slave) = terminal(100, 20);
    let probe = slave.try_clone().expect("clone");
    let tty = TtyProxy::with_files(slave.try_clone().expect("clone"), slave);
    let user = tokio::task::spawn_blocking(move || {
        let mut seen = String::new();
        read_until(&mut master, &mut seen, "> GET     /live");
        read_until(&mut master, &mut seen, "Connected  1 requests");
        master.write_all(b"l").expect("type");
        read_until(&mut master, &mut seen, "layout=vertical");
        master.write_all(b"q").expect("type");
        read_until(&mut master, &mut seen, "\u{1b}[?1049l");
        // The master is handed back: on Linux a terminal whose master is
        // closed answers attribute queries with EIO.
        (seen, master)
    });
    let shutdown = CancellationToken::new();
    let watched = watch_on(
        &tty,
        "t".to_owned(),
        &url,
        Layout::Horizontal,
        "",
        DEFAULT_WS_MESSAGE_BYTES,
        &shutdown,
    );
    let watched = tokio::time::timeout(WAIT, watched).await.expect("in time");
    assert!(watched.is_ok(), "{watched:?}");
    let (seen, _master) = user.await.expect("user");
    assert!(seen.starts_with("\u{1b}[?1049h\u{1b}[?25l"));
    assert!(tcgetattr(&probe)
        .expect("attributes")
        .local_modes
        .contains(LocalModes::ICANON));
}

#[tokio::test(flavor = "multi_thread")]
async fn it_shows_why_the_server_does_not_open_it() {
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
    let url = format!("ws://{}/t", listener.local_addr().expect("address"));
    tokio::spawn(async move {
        let (mut stream, _) = listener.accept().await.expect("accept");
        let read = stream.read(&mut [0; 4096]).await.expect("a request");
        assert!(read > 0);
        let said = json!({"detail": "insufficient\u{1b} [b]privileges"}).to_string();
        let head = format!(
            "HTTP/1.1 403 Forbidden\r\nContent-Length: {}\r\n\r\n",
            said.len()
        );
        let answered = stream.write_all((head + &said).as_bytes()).await;
        answered.expect("answered");
    });
    let (mut master, slave) = terminal(200, 24);
    let tty = TtyProxy::with_files(slave.try_clone().expect("clone"), slave);
    let shutdown = CancellationToken::new();
    let stop = shutdown.clone();
    let user = tokio::task::spawn_blocking(move || {
        let mut seen = String::new();
        let why = "t  Disconnected: insufficient [b]privileges  0 requests";
        read_until(&mut master, &mut seen, why);
        stop.cancel();
        read_until(&mut master, &mut seen, "\u{1b}[?1049l");
    });
    let watched = watch_on(
        &tty,
        "t".to_owned(),
        &url,
        Layout::Modal,
        "",
        DEFAULT_WS_MESSAGE_BYTES,
        &shutdown,
    );
    let watched = tokio::time::timeout(WAIT, watched).await.expect("in time");
    assert!(watched.is_ok(), "{watched:?}");
    user.await.expect("user");
}

#[tokio::test(flavor = "multi_thread")]
async fn being_told_to_stop_puts_the_terminal_back_too() {
    let (url, _authorization) = server(Vec::new(), true).await;
    let (mut master, slave) = terminal(80, 24);
    let tty = TtyProxy::with_files(slave.try_clone().expect("clone"), slave);
    let shutdown = CancellationToken::new();
    let stop = shutdown.clone();
    let user = tokio::task::spawn_blocking(move || {
        let mut seen = String::new();
        read_until(&mut master, &mut seen, "  Connected");
        stop.cancel();
        read_until(&mut master, &mut seen, "\u{1b}[?1049l");
    });
    let watched = watch_on(
        &tty,
        "t".to_owned(),
        &url,
        Layout::Modal,
        "",
        DEFAULT_WS_MESSAGE_BYTES,
        &shutdown,
    );
    let watched = tokio::time::timeout(WAIT, watched).await.expect("in time");
    assert!(watched.is_ok(), "{watched:?}");
    user.await.expect("user");
    assert!(!tty.active());
}

#[tokio::test]
async fn a_file_is_not_a_terminal() {
    let file = tempfile::tempfile().expect("file");
    let tty = TtyProxy::with_files(file.try_clone().expect("clone"), file);
    let shutdown = CancellationToken::new();
    let watched = watch_on(
        &tty,
        "t".to_owned(),
        "ws://x/",
        Layout::Modal,
        "",
        DEFAULT_WS_MESSAGE_BYTES,
        &shutdown,
    )
    .await;
    assert!(matches!(watched, Err(CliError::Pty(_))), "{watched:?}");
}
