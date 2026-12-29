// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! A WebSocket message sent in several fragments is one message, on each of the
//! server's sockets.

#![cfg(test)]

mod server_support;
mod server_ws_kit;

use futures_util::SinkExt as _;
use provide_uterm::server::encode_message;
use provide_uterm::tunnelclient::{encode_frame, CHANNEL_DATA, FLAG_DATA};
use serde_json::{json, Value};
use server_support::{TestServer, WORKER_TOKEN};
use server_ws_kit::{browser, eventually, hub, worker, Peer, Setup};
use tokio::net::TcpStream;
use tokio_tungstenite::tungstenite::protocol::frame::coding::{Data, OpCode};
use tokio_tungstenite::tungstenite::protocol::frame::Frame;
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::WebSocketStream;

/// Sends `message` one byte to a fragment, so that characters and control
/// headers are split as well, with a ping among them.
async fn fragments(socket: &mut WebSocketStream<TcpStream>, kind: Data, message: &[u8]) {
    let last = message.len() - 1;
    for (index, byte) in message.iter().enumerate() {
        let code = if index == 0 { kind } else { Data::Continue };
        let frame = Frame::message(vec![*byte], OpCode::Data(code), index == last);
        socket.send(Message::Frame(frame)).await.unwrap();
        if index == 1 {
            let ping = Message::Ping(b"between".to_vec().into());
            socket.send(ping).await.unwrap();
        }
    }
}

async fn text(peer: &mut Peer, message: &str) {
    fragments(&mut peer.socket, Data::Text, message.as_bytes()).await;
}

fn frame(value: &Value) -> String {
    encode_message(value.as_object().unwrap())
}

async fn session() -> (TestServer, Peer, Peer) {
    let server = Setup::new().start().await;
    let mut worker = worker(&server, "s").await;
    let hello = json!({"type": "worker_hello", "input_mode": "open"});
    worker.send(hello).await;
    eventually("open mode", || hub(&server).is_input_open_mode("s")).await;
    let (browser, _) = browser(&server, "s", &server.tokens.admin).await;
    (server, worker, browser)
}

#[tokio::test]
async fn a_browser_message_in_fragments_is_one() {
    let (server, mut worker, mut browser) = session().await;
    let input = json!({"type": "input", "data": "h\u{e9}\u{1f600}\r"});
    text(&mut browser, &frame(&input)).await;
    assert_eq!(worker.until("term").await["data"], "h\u{e9}\u{1f600}\r");
    // And so is the one after it.
    browser.send(json!({"type": "input", "data": "ls\r"})).await;
    assert_eq!(worker.until("term").await["data"], "ls\r");
    server.stop().await;
}

#[tokio::test]
async fn a_worker_message_in_fragments_is_one() {
    let (server, mut worker, mut browser) = session().await;
    let snapshot = json!({
        "type": "snapshot", "screen": "h\u{e9}llo", "cols": 80, "rows": 24,
        "cursor": {"x": 0, "y": 0}, "ts": 1.5,
    });
    // Output and a control frame in one message.
    let message = format!("\u{1f600}out{}", frame(&snapshot));
    text(&mut worker, &message).await;
    assert_eq!(browser.until("term").await["data"], "\u{1f600}out");
    assert_eq!(browser.until("snapshot").await["screen"], "h\u{e9}llo");
    server.stop().await;
}

#[tokio::test]
async fn a_tunnel_message_in_fragments_is_one() {
    let server = Setup::new().start().await;
    let mut agent = server.websocket("/tunnel/s", WORKER_TOKEN).await.unwrap();
    eventually("the agent is there", || hub(&server).has_worker_socket("s")).await;
    let (mut browser, _) = browser(&server, "s", &server.tokens.admin).await;
    let data = encode_frame(CHANNEL_DATA, "h\u{e9}\u{1f600}".as_bytes(), FLAG_DATA);
    fragments(&mut agent, Data::Binary, &data).await;
    assert_eq!(browser.until("term").await["data"], "h\u{e9}\u{1f600}");
    server.stop().await;
}
