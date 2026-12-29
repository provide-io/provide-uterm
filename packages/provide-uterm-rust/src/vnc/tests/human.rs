// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! The browser relay, over a real WebSocket and real gRPC.

use std::time::Duration;

use futures_util::{SinkExt, StreamExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::mpsc;
use tokio::task::JoinHandle;
use tokio_tungstenite::tungstenite::protocol::frame::coding::CloseCode;
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::{accept_async_with_config, client_async, WebSocketStream};

use super::super::{
    relay_websocket_config, serve_human_relay, RelayPrincipal, StrictPolicyEngine, VncError,
    DRIVE_FBUR,
};
use super::proxy::{plaintext, Call, MISSING_VM};

/// A viewer's handshake: version, security type, `ClientInit`.
const HANDSHAKE: &[u8] = b"RFB 003.008\n\x01\0";
const KEY: [u8; 8] = [4, 1, 0, 0, 0, 0, 0, 0x61];
const UPDATE_REQUEST: [u8; 10] = [3, 0, 0, 0, 0, 0, 0, 2, 0, 2];

struct Relay {
    browser: WebSocketStream<TcpStream>,
    calls: mpsc::UnboundedReceiver<Call>,
    done: JoinHandle<Result<(), VncError>>,
}

async fn relay(vm_name: &'static str, lease_id: &'static str, drive: Option<Duration>) -> Relay {
    let (channel, calls) = plaintext().await;
    let listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
    let addr = listener.local_addr().unwrap();
    let done = tokio::spawn(async move {
        let (socket, _) = listener.accept().await.unwrap();
        let ws = accept_async_with_config(socket, Some(relay_websocket_config()))
            .await
            .unwrap();
        let who = RelayPrincipal {
            session_id: "s",
            lease_id,
            principal_id: "p",
            principal_role: "operator",
        };
        serve_human_relay(ws, channel, vm_name, Some(&StrictPolicyEngine), &who, drive).await
    });
    let socket = TcpStream::connect(addr).await.unwrap();
    let (browser, _) = client_async(format!("ws://{addr}/"), socket).await.unwrap();
    Relay {
        browser,
        calls,
        done,
    }
}

impl Relay {
    async fn send(&mut self, data: &[u8]) {
        let message = Message::Binary(data.to_vec().into());
        self.browser.send(message).await.unwrap();
    }

    /// Read to the close frame and return its code.
    async fn close_code(&mut self) -> CloseCode {
        loop {
            if let Message::Close(frame) = self.browser.next().await.unwrap().unwrap() {
                return frame.unwrap().code;
            }
        }
    }
}

// Wait for the relay to forward the bytes before advancing virtual time.
// Accepting the upstream call alone leaves the proxy setup racing the timers.
#[tokio::test]
async fn a_viewer_stalled_during_the_handshake_hits_the_rfb_deadline() {
    let mut relay = relay("vm", "lease", None).await;
    let mut call = relay.calls.recv().await.unwrap();
    let version = &HANDSHAKE[..12];
    relay.send(version).await;
    assert_eq!(hear(&mut call, 1).await, version);
    tokio::time::pause();
    let error = relay.done.await.unwrap().unwrap_err();
    assert_eq!(error.to_string(), "rfb client input: timed out");
}

/// Between messages only WebSocket keepalive can end the idle connection.
#[tokio::test]
async fn a_viewer_that_does_not_answer_is_gone() {
    let mut relay = relay("vm", "lease", None).await;
    let mut call = relay.calls.recv().await.unwrap();
    relay.send(HANDSHAKE).await;
    assert_eq!(hear(&mut call, 3).await, HANDSHAKE);
    tokio::time::pause();
    let error = relay.done.await.unwrap().unwrap_err();
    assert_eq!(
        error.to_string(),
        "rfb client input: IO error: keepalive ping timeout"
    );
}

async fn hear(call: &mut Call, messages: usize) -> Vec<u8> {
    let mut heard = Vec::new();
    for _ in 0..messages {
        heard.extend(call.hear().await.unwrap());
    }
    heard
}

#[tokio::test]
async fn relays_both_ways_until_the_console_ends() {
    let mut relay = relay("vm1", "lease", None).await;
    let mut call = relay.calls.recv().await.unwrap();
    assert_eq!(call.vm_name, "vm1");
    call.say(b"video-frame").await;
    let frame = relay.browser.next().await.unwrap().unwrap();
    assert_eq!(frame, Message::Binary(b"video-frame".to_vec().into()));

    relay.send(HANDSHAKE).await;
    relay
        .browser
        .send(Message::Ping(vec![1].into()))
        .await
        .unwrap();
    relay.send(&KEY[..3]).await;
    relay.send(&KEY[3..]).await;
    assert_eq!(hear(&mut call, 4).await, [HANDSHAKE, &KEY].concat());

    drop(call);
    assert_eq!(relay.close_code().await, CloseCode::Normal);
    relay.done.await.unwrap().unwrap();
}

#[tokio::test]
async fn a_viewer_without_the_lease_only_watches() {
    let mut relay = relay("vm1", "", None).await;
    let mut call = relay.calls.recv().await.unwrap();
    let sent = [HANDSHAKE, &KEY, &UPDATE_REQUEST].concat();
    relay.send(&sent).await;
    assert_eq!(
        hear(&mut call, 4).await,
        [HANDSHAKE, &UPDATE_REQUEST].concat()
    );
}

#[tokio::test]
async fn the_browser_leaving_releases_the_console() {
    let mut relay = relay("vm1", "lease", None).await;
    let mut call = relay.calls.recv().await.unwrap();
    relay.send(HANDSHAKE).await;
    hear(&mut call, 3).await;
    relay.browser.close(None).await.unwrap();
    relay.done.await.unwrap().unwrap();
    assert_eq!(call.hear().await, None);
}

#[tokio::test]
async fn what_was_pressed_is_let_go_of_when_the_browser_leaves() {
    let mut relay = relay("vm1", "lease", None).await;
    let mut call = relay.calls.recv().await.unwrap();
    let click = [5, 1, 0, 3, 0, 4];
    relay.send(&[HANDSHAKE, &KEY, &click].concat()).await;
    hear(&mut call, 5).await;
    relay.browser.close(None).await.unwrap();
    let let_go = [&[4, 0, 0, 0, 0, 0, 0, 0x61][..], &[5, 0, 0, 3, 0, 4]].concat();
    assert_eq!(hear(&mut call, 2).await, let_go);
    assert_eq!(call.hear().await, None);
    relay.done.await.unwrap().unwrap();
}

#[tokio::test]
async fn the_browser_vanishing_ends_the_relay() {
    let mut relay = relay("vm1", "lease", None).await;
    let mut call = relay.calls.recv().await.unwrap();
    drop(relay.browser);
    assert!(relay.done.await.unwrap().is_err());
    assert_eq!(call.hear().await, None);
}

#[tokio::test]
async fn failures_close_with_an_error_code() {
    let mut refused = relay(MISSING_VM, "lease", None).await;
    assert_eq!(refused.close_code().await, CloseCode::Error);
    assert!(refused.done.await.unwrap().is_err());

    let mut confused = relay("vm1", "lease", None).await;
    let _call = confused.calls.recv().await.unwrap();
    confused.send(b"RFB 003.008\n\x02").await;
    assert_eq!(confused.close_code().await, CloseCode::Error);
    let err = confused.done.await.unwrap().unwrap_err();
    assert!(matches!(err, VncError::UnsupportedSecurityType(2)));

    let mut failing = relay("vm1", "lease", None).await;
    let call = failing.calls.recv().await.unwrap();
    let status = tonic::Status::unavailable("console lost");
    call.to_client.send(Err(status)).await.unwrap();
    assert_eq!(failing.close_code().await, CloseCode::Error);
    let err = failing.done.await.unwrap().unwrap_err().to_string();
    assert!(err.contains("console lost"), "{err}");
}

#[tokio::test]
async fn updates_are_driven_once_the_browser_has_asked() {
    let mut relay = relay("vm1", "lease", Some(Duration::from_millis(1))).await;
    let mut call = relay.calls.recv().await.unwrap();
    relay.send(HANDSHAKE).await;
    relay.send(&KEY).await;
    relay.send(&UPDATE_REQUEST).await;
    let before = [HANDSHAKE, &KEY, &UPDATE_REQUEST].concat();
    assert_eq!(hear(&mut call, 5).await, before, "nothing injected earlier");
    for _ in 0..3 {
        assert_eq!(call.hear().await.unwrap(), DRIVE_FBUR);
    }
    drop(call);
    relay.done.await.unwrap().unwrap();
}
