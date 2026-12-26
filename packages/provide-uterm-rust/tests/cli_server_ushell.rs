// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! The type `ushell` on the server that `uterm server` runs: its commands run in
//! the server, and whoever comes late sees the screen that the others have.

// Reason: a test asserts by panicking.
#![allow(clippy::expect_used, clippy::panic)]

mod hosted_kit;

use futures_util::{SinkExt as _, StreamExt as _};
use hosted_kit::{until, within, Home, Hosted, NO_SESSIONS};
use provide_uterm::controlchannel::{encode_control_frame, Chunk, Decoder, DecoderOptions};
use provide_uterm::shell::{CLEAR_SCREEN, PROMPT};
use serde_json::{json, Value};
use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::mpsc;
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::WebSocketStream;

const RECORDING: &str = "{\"version\": 2}\n[0, \"o\", \"<tick>\"]\n[0.3, \"o\", \"<tock>\"]\n";

/// Serves the recording at any path but `/never`, which has no answer, and says
/// when whoever asked for that has gone.
async fn pages() -> (String, mpsc::UnboundedReceiver<()>) {
    let listener = TcpListener::bind(("127.0.0.1", 0)).await.expect("bound");
    let url = format!("http://{}", listener.local_addr().expect("an address"));
    let (gone, has_gone) = mpsc::unbounded_channel();
    tokio::spawn(async move {
        while let Ok((mut stream, _)) = listener.accept().await {
            let gone = gone.clone();
            tokio::spawn(async move {
                let mut request = vec![0; 4096];
                let read = stream.read(&mut request).await.unwrap_or(0);
                if request[..read].starts_with(b"GET /never") {
                    while stream.read(&mut request).await.is_ok_and(|read| read > 0) {}
                    let _ = gone.send(());
                    return;
                }
                let head = format!("HTTP/1.1 200 OK\r\nContent-Length: {}\r\n", RECORDING.len());
                let answer = format!("{head}Connection: close\r\n\r\n{RECORDING}");
                let _ = stream.write_all(answer.as_bytes()).await;
            });
        }
    });
    (url, has_gone)
}

/// Somebody's page of a session.
struct Page {
    socket: WebSocketStream<TcpStream>,
    decoder: Decoder,
    printed: String,
    screens: Vec<String>,
}

impl Page {
    async fn open(server: &Hosted, id: &str) -> Self {
        let path = format!("/ws/browser/{id}/term");
        Self {
            socket: server.websocket(&path, &server.token).await,
            decoder: Decoder::new(DecoderOptions::default()),
            printed: String::new(),
            screens: Vec::new(),
        }
    }

    async fn types(&mut self, keys: &str) {
        self.printed.clear();
        let input = json!({"type": "input", "data": keys});
        let frame = encode_control_frame(input.as_object().expect("an object"));
        self.socket.send(Message::text(frame)).await.expect("sent");
    }

    async fn read(&mut self) {
        let message = self.socket.next().await.expect("open").expect("a message");
        let Message::Text(text) = message else {
            return;
        };
        for chunk in self.decoder.feed(&text).expect("frames") {
            match chunk {
                Chunk::Data(data) => self.printed.push_str(&data),
                Chunk::Garbled(text) => panic!("garbled: {text:?}"),
                Chunk::Control(frame) => {
                    if let Some(screen) = frame.get("screen").and_then(Value::as_str) {
                        self.screens.push(screen.to_owned());
                    }
                }
            }
        }
    }

    async fn prints(&mut self, wanted: &str) {
        let reading = async {
            while !self.printed.contains(wanted) {
                self.read().await;
            }
        };
        let read = tokio::time::timeout(hosted_kit::WAIT, reading).await;
        assert!(read.is_ok(), "no {wanted:?} in {:?}", self.printed);
    }

    /// Reads until this page is sent a screen that `is_it`.
    async fn is_sent(&mut self, is_it: impl Fn(&str) -> bool) {
        let reading = async {
            while !self.screens.iter().any(|screen| is_it(screen)) {
                self.read().await;
            }
        };
        let read = tokio::time::timeout(hosted_kit::WAIT, reading).await;
        assert!(read.is_ok(), "only {:?}", self.screens);
    }
}

async fn started(server: &Hosted, id: &str) {
    let made = json!({"session_id": id, "connector_type": "ushell", "auto_start": true});
    let (status, answer) = server.call("POST", "/api/sessions", Some(made)).await;
    assert_eq!(status, 200, "{answer}");
    until("the prompt", || async {
        screen(server, id).await.ends_with(PROMPT)
    })
    .await;
}

async fn screen(server: &Hosted, id: &str) -> String {
    let path = format!("/api/sessions/{id}/snapshot");
    let (_, shown) = server.call("GET", &path, None).await;
    shown["screen"].as_str().unwrap_or_default().to_owned()
}

#[tokio::test]
async fn commands_run_and_animations_end() {
    let home = Home::new();
    let server = home.serve(NO_SESSIONS).await;
    let (url, _gone) = pages().await;
    started(&server, "u1").await;
    let mut page = Page::open(&server, "u1").await;
    for (keys, wanted) in [
        ("help\r", "ushell commands"),
        ("py 1 + 1\r", "unknown command: 'py'"),
        ("env\r", "(empty context)"),
    ] {
        page.types(keys).await;
        page.prints(wanted).await;
        page.prints(PROMPT).await;
    }

    page.types(&format!("cast --loop {url}\r")).await;
    page.prints(&format!("<tock>{CLEAR_SCREEN}<tick>")).await;
    until("a late viewer's picture", || async {
        screen(&server, "u1").await.contains("<tick>")
    })
    .await;
    page.types("\x03").await;
    let end = format!("^C\r\n{PROMPT}");
    page.prints(&end).await;
    let later = tokio::time::sleep(std::time::Duration::from_millis(500));
    tokio::select! {
        () = later => {}
        () = async { loop { page.read().await; } } => {}
    }
    assert!(page.printed.ends_with(&end), "{:?}", page.printed);
    server.stop().await;
}

#[tokio::test]
async fn who_comes_late_sees_what_the_others_see() {
    let home = Home::new();
    let server = home.serve(NO_SESSIONS).await;
    started(&server, "u1").await;
    let mut page = Page::open(&server, "u1").await;
    page.types("one\rtwo\rhe").await;
    page.prints("unknown command: 'two'").await;
    let mut late = Page::open(&server, "u1").await;
    let shown = ["a small command shell", "'one'", "'two'"];
    late.is_sent(|screen| shown.iter().all(|part| screen.contains(part)))
        .await;

    let (status, _) = server.call("POST", "/api/sessions/u1/clear", None).await;
    assert_eq!(status, 200);
    let empty = format!("{CLEAR_SCREEN}{PROMPT}");
    // Who was there has it cleared, too.
    page.prints(&empty).await;
    until("an empty screen", || async {
        screen(&server, "u1").await == empty
    })
    .await;
    let mut later = Page::open(&server, "u1").await;
    later.is_sent(|screen| screen == empty).await;
    // The half of a line that was typed before is gone.
    page.types("lp\r").await;
    page.prints("unknown command: 'lp'").await;
    server.stop().await;
}

/// A page that hangs holds up neither other keys nor the end of the session.
#[tokio::test]
async fn nobody_waits_for_a_command() {
    let home = Home::new();
    let server = home.serve(NO_SESSIONS).await;
    let (url, mut gone) = pages().await;
    started(&server, "u1").await;
    let mut page = Page::open(&server, "u1").await;
    page.types(&format!("fetch {url}/never\r")).await;
    page.prints("/never\r\n").await;
    for (method, path) in [
        ("GET", "/api/sessions/u1/snapshot"),
        ("POST", "/api/sessions/u1/clear"),
        ("DELETE", "/api/sessions/u1"),
    ] {
        let (status, answer) = within(server.call(method, path, None)).await;
        assert_eq!(status, 200, "{method} {path}: {answer}");
    }
    within(gone.recv()).await.expect("its request has ended");
    server.stop().await;
}

#[tokio::test]
async fn commands_keep_to_the_internet_when_they_are_told_to() {
    let home = Home::new();
    let config = format!("{NO_SESSIONS}[security]\nushell_block_private_addresses = true\n");
    let server = home.serve(&config).await;
    let (url, _gone) = pages().await;
    started(&server, "u1").await;
    let mut page = Page::open(&server, "u1").await;
    page.types(&format!("fetch {url}\r")).await;
    page.prints("security.ushell_block_private_addresses").await;
    server.stop().await;
}
