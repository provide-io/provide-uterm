// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Messages from a browser, raw or as control frames: the connection ends the
//! way the protocol says, and the server goes on.

#![no_main]

use std::net::SocketAddr;
use std::sync::{Arc, LazyLock};
use std::time::Duration;

use futures_util::{SinkExt as _, StreamExt as _};
use libfuzzer_sys::fuzz_target;
use provide_uterm::hub::{new_real_clock, InMemoryResumeStore};
use provide_uterm::server::{encode_message, MemoryRegistry, ServerBuilder, ServerCore};
use provide_uterm::serverconfig::{Secret, UtermServerConfig};
use serde_json::{json, Value};
use tokio::net::{TcpListener, TcpStream};
use tokio::runtime::{Builder, Runtime};
use tokio_tungstenite::client_async;
use tokio_tungstenite::tungstenite::client::IntoClientRequest as _;
use tokio_tungstenite::tungstenite::Message;

const KINDS: &[&str] = &[
    "input",
    "resume",
    "presence_update",
    "queued_input",
    "control_request",
    "fanout_send",
    "snapshot_req",
    "analyze_req",
    "heartbeat",
    "hijack_request",
    "hijack_step",
    "hijack_release",
    "ping",
    "http_action",
];
const TOKEN: &str = "fuzzing-token-of-forty-characters-or-more";

/// One server for all runs, in test mode, where everybody is an admin.
static SERVER: LazyLock<(Runtime, SocketAddr)> = LazyLock::new(|| {
    let runtime = Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("a runtime");
    let mut config = UtermServerConfig::default();
    config.auth.worker_bearer_token = Some(Secret::new(TOKEN.to_owned()));
    let clock = new_real_clock();
    let store = Arc::new(InMemoryResumeStore::new(Arc::clone(&clock)));
    let core = ServerCore::new(&config, clock, |hub| {
        hub.resume_store = Some(store);
        hub.browser_rate_limit_per_sec = 1e6;
        hub.browser_control_rate_limit_per_sec = 1e6;
    })
    .expect("a core");
    let server = ServerBuilder::new(config, core, Arc::new(MemoryRegistry::new()))
        .test_mode(true)
        .build();
    let listener = runtime
        .block_on(TcpListener::bind("127.0.0.1:0"))
        .expect("a port");
    let address = listener.local_addr().expect("an address");
    runtime.spawn(server.serve(listener, std::future::pending()));
    (runtime, address)
});

fn message(kind: u8, text: &str) -> String {
    let Some(kind) = KINDS.get(usize::from(kind)) else {
        return text.to_owned();
    };
    let nested = serde_json::from_str(text).unwrap_or_else(|_| Value::from(text));
    let frame = json!({
                "type": kind, "data": nested, "token": nested, "group_id": nested, "scroll_line": nested,
                "typing": nested, "keys": nested,
    });
    let Value::Object(frame) = frame else {
        unreachable!()
    };
    encode_message(&frame)
}

fuzz_target!(|messages: Vec<(u8, &str)>| {
    provide_uterm_fuzz::pace_connection();
    let (runtime, address) = &*SERVER;
    let exchange = async {
        let mut request = format!("ws://{address}/ws/browser/w/term")
            .into_client_request()
            .expect("a request");
        let bearer = format!("Bearer {TOKEN}").parse().expect("a header");
        request.headers_mut().insert("authorization", bearer);
        let stream = TcpStream::connect(address).await.expect("a connection");
        let (mut socket, _) = client_async(request, stream).await.expect("a handshake");
        for (kind, text) in messages {
            // It may have been closed already.
            let _ = socket.send(Message::text(message(kind, text))).await;
        }
        let _ = socket.close(None).await;
        while let Some(Ok(received)) = socket.next().await {
            if let Message::Close(Some(frame)) = received {
                let code = u16::from(frame.code);
                assert!(
                    [1000, 1002, 1003, 1005].contains(&code),
                    "{code}: {}",
                    frame.reason
                );
            }
        }
    };
    runtime
        .block_on(async { tokio::time::timeout(Duration::from_secs(10), exchange).await })
        .expect("an end");
});
