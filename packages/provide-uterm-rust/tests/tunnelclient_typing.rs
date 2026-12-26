// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! What a viewer types reaches the program at the far end of a tunnel, and
//! nothing else does: a real server, real sockets and a real agent. Tests of
//! one side alone agreed with their doubles, and both were wrong.
#![cfg(unix)]
// Reason: a test asserts by panicking, in its helpers as in its test functions.
#![allow(clippy::unwrap_used, clippy::unwrap_in_result, clippy::panic)]

mod server_support;
mod server_ws_kit;

use std::collections::VecDeque;
use std::io::{self, Read, Write};
use std::sync::mpsc::{channel, Receiver, Sender};
use std::sync::{Arc, Mutex};

use provide_uterm::bridge::InputMode;
use provide_uterm::tunnelclient::*;
use serde_json::{json, Value};
use server_support::{config, golden, within, TestServer};
use server_ws_kit::Peer;
use tokio::net::TcpListener;
use tokio_tungstenite::tungstenite::Message;

use futures_util::SinkExt as _;

const TYPED: [&str; 5] = [
    "ls -la\r",
    "x",
    "\u{e9}\u{2603}",
    "\x02\0GET / HTTP/1.1\r\n",
    "\x01\x01",
];

/// A tunnel of the server's and its agent's connection.
async fn tunnel(server: &TestServer) -> (String, Client) {
    let body = json!({"tunnel_type": "terminal", "display_name": "t"});
    let body = body.as_object().unwrap();
    let made = create_tunnel(&server.base_url, body, &server.tokens.admin, "test").await;
    let info = made.unwrap();
    let endpoint = format!("ws://{}/tunnel/{}", server.address, info.tunnel_id);
    let agent = Client::new(&endpoint, &info.worker_token).unwrap();
    within(agent.connect()).await.unwrap();
    (info.tunnel_id, agent)
}

/// A browser that types what no agent of a terminal has to do with, and then
/// each of [`TYPED`].
async fn typing(server: &TestServer, id: &str) -> Peer {
    let hub = &server.server.state().hub;
    within(async {
        while !hub.has_worker_socket(id) {
            tokio::time::sleep(std::time::Duration::from_millis(2)).await;
        }
    })
    .await;
    assert!(hub.set_input_mode(id, InputMode::Open).await.is_ok());
    let path = format!("/ws/browser/{id}/term");
    let browser = server.websocket(&path, &server.tokens.admin).await;
    let mut browser = Peer::new(browser.unwrap());
    browser
        .send(json!({"type": "http_intercept_toggle", "enabled": true}))
        .await;
    for text in TYPED {
        browser.send(json!({"type": "input", "data": text})).await;
    }
    browser
}

#[tokio::test]
async fn a_shared_program_gets_what_was_typed_and_nothing_else() {
    let server = TestServer::start(config()).await;
    let (id, agent) = tunnel(&server).await;
    let typed = TYPED.concat();
    let script = format!(
        "stty raw -echo; echo ready; head -c {} | od -An -v -tx1; echo done",
        typed.len()
    );
    let program = ["sh".to_owned(), "-c".to_owned(), script];
    let terminal = SpawnedPty::spawn(&program).unwrap();
    let (stop, stopped) = tokio::sync::oneshot::channel::<()>();
    let path = format!("/ws/browser/{id}/term");
    let watching = server.websocket(&path, &server.tokens.admin).await;
    let mut watching = Peer::new(watching.unwrap());
    let sharing = tokio::spawn(async move {
        let stopped = async {
            let _ = stopped.await;
        };
        bridge_share(&agent, &terminal, stopped).await.unwrap();
        agent.close().await;
    });
    let mut shown = String::new();
    let mut browser = None;
    while !shown.contains("done") {
        shown += watching.until("term").await["data"].as_str().unwrap();
        if browser.is_none() && shown.contains("ready") {
            browser = Some(typing(&server, &id).await);
        }
    }
    let (_, dump) = shown.split_once("ready").unwrap();
    let dump = dump.replace("done", "");
    let got: String = dump.split_whitespace().collect();
    assert_eq!(got, hex::encode(&typed));
    // The program has ended, and the agent with it.
    within(sharing).await.unwrap();
    drop(stop);
    server.stop().await;
}

/// `uterm tunnel` writes what comes on the TCP channel to its service, so no
/// one who types may name a channel.
#[tokio::test]
async fn nobody_types_a_frame_for_another_channel() {
    let server = TestServer::start(config()).await;
    let (id, agent) = tunnel(&server).await;
    let _browser = typing(&server, &id).await;
    let toggled = within(agent.recv()).await.unwrap();
    assert_eq!(toggled.channel, CHANNEL_HTTP);
    for text in TYPED {
        let frame = within(agent.recv()).await.unwrap();
        assert_eq!((frame.channel, frame.flags), (CHANNEL_DATA, FLAG_DATA));
        assert_eq!(frame.payload, text.as_bytes());
    }
    server.stop().await;
}

/// The terminal of a row: it reads what the row says, and notes what is
/// written.
struct Scripted {
    reads: Mutex<Option<(VecDeque<Value>, Receiver<()>)>>,
    written: Arc<Mutex<Vec<u8>>>,
}

struct Reads(VecDeque<Value>, Receiver<()>);

impl Read for Reads {
    fn read(&mut self, into: &mut [u8]) -> io::Result<usize> {
        match self.0.pop_front() {
            Some(Value::String(text)) if !text.is_empty() => {
                into[..text.len()].copy_from_slice(text.as_bytes());
                Ok(text.len())
            }
            // Quiet from here on, so that what is received is heard to its end.
            _ => {
                let _ = self.1.recv();
                Ok(0)
            }
        }
    }
}

struct Written(Arc<Mutex<Vec<u8>>>);

impl Write for Written {
    fn write(&mut self, data: &[u8]) -> io::Result<usize> {
        self.0.lock().unwrap().extend(data);
        Ok(data.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

impl PtySource for Scripted {
    fn reader(&self) -> Result<Box<dyn Read + Send>, PtyError> {
        let (reads, end) = self.reads.lock().unwrap().take().unwrap();
        Ok(Box::new(Reads(reads, end)))
    }

    fn writer(&self) -> Result<Box<dyn Write + Send>, PtyError> {
        Ok(Box::new(Written(Arc::clone(&self.written))))
    }

    fn close(&self) -> Result<(), PtyError> {
        Ok(())
    }
}

/// What the log of a row has of one kind.
fn logged(row: &Value, kinds: &[&str]) -> String {
    let log = row["log"].as_array().unwrap().iter();
    let of_kind = log.filter(|entry| kinds.contains(&entry[0].as_str().unwrap()));
    of_kind.map(|entry| entry[1].as_str().unwrap()).collect()
}

#[tokio::test]
async fn the_agent_unframes_every_message_as_the_reference_does() {
    let corpus = golden("share");
    let rows = corpus["bridges"].as_array().unwrap();
    assert_eq!(rows.len(), 12);
    for row in rows {
        let listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
        let url = format!("ws://{}/tunnel/t", listener.local_addr().unwrap());
        let agent = Client::new(&url, "").unwrap();
        let accepting = async {
            let (stream, _) = listener.accept().await.unwrap();
            tokio_tungstenite::accept_async(stream).await.unwrap()
        };
        let (connected, mut server) = tokio::join!(agent.connect(), accepting);
        connected.unwrap();
        let reads: VecDeque<Value> = row["reads"].as_array().unwrap().clone().into();
        let (end, ended): (Sender<()>, _) = channel();
        let terminal = Scripted {
            reads: Mutex::new(Some((reads, ended))),
            written: Arc::default(),
        };
        let written = Arc::clone(&terminal.written);
        let sharing =
            tokio::spawn(
                async move { bridge_share(&agent, &terminal, std::future::pending()).await },
            );
        // What the terminal shows goes out before anything comes in.
        let sent = logged(row, &["send"]);
        let mut heard = String::new();
        while heard.len() < sent.len() {
            let message = within(futures_util::StreamExt::next(&mut server)).await;
            heard += &hex::encode(message.unwrap().unwrap().into_data());
        }
        assert_eq!(heard, sent, "{}", row["name"]);
        for message in row["receives"].as_array().unwrap() {
            let Some(message) = message.as_str() else {
                break; // the socket fails
            };
            let message = hex::decode(message).unwrap();
            server.send(Message::Binary(message.into())).await.unwrap();
        }
        let want = logged(row, &["write", "write_local"]);
        within(async {
            while written.lock().unwrap().len() < want.len() {
                tokio::time::sleep(std::time::Duration::from_millis(2)).await;
            }
        })
        .await;
        let got = written.lock().unwrap().clone();
        assert_eq!(String::from_utf8(got).unwrap(), want, "{}", row["name"]);
        // One of the two ends, and which it was is told apart.
        let is_lost = row["lost"].as_bool().unwrap();
        let (mut end, mut server) = (Some(end), Some(server));
        if is_lost {
            server = None;
        } else {
            end = None;
        }
        let ended = within(sharing).await.unwrap();
        assert_eq!(matches!(ended, Err(ShareError::Lost(_))), is_lost);
        assert_eq!(ended.is_ok(), !is_lost, "{ended:?}");
        drop((end, server));
    }
}
