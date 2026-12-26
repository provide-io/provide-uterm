// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! The reference's corpus of a worker's frames that nobody can read: one bad
//! frame ends neither the worker nor its viewers.

#![cfg(test)]

mod server_support;
mod server_ws_kit;

use futures_util::SinkExt as _;
use provide_uterm::tunnelclient::{
    encode_frame, CHANNEL_CONTROL, CHANNEL_DATA, CHANNEL_HTTP, FLAG_DATA,
};
use serde_json::{json, Value};
use server_support::{golden, WORKER_TOKEN};
use server_ws_kit::{browser, eventually, hub, Peer, Setup};
use tokio_tungstenite::tungstenite::Message;

/// A message with `payload` for a tunnel's `channel`, or for a worker's control
/// channel.
fn framed(channel: Option<u8>, payload: &str) -> Message {
    match channel {
        Some(channel) => {
            let frame = encode_frame(channel, payload.as_bytes(), FLAG_DATA);
            Message::Binary(frame.into())
        }
        None => Message::Text(format!("\u{10}\u{2}{:08x}:{payload}", payload.len()).into()),
    }
}

/// What comes of `row` on a server of its own, as the corpus has it.
async fn replay(corpus: &Value, row: &Value, channel: Option<u8>) -> Value {
    let (setup, clock) = Setup::new().manual_clock();
    let server = setup.start().await;
    let path = match channel {
        Some(_) => "/tunnel/s",
        None => "/ws/worker/s/term",
    };
    let worker = server.websocket(path, WORKER_TOKEN).await.unwrap();
    let mut worker = Peer::new(worker);
    let hub = hub(&server);
    eventually("the worker is there", || hub.has_worker_socket("s")).await;
    let (mut viewer, _) = browser(&server, "s", &server.tokens.operator).await;
    let _ = viewer.heard().await;
    clock.set_wall(corpus["now"].as_f64().unwrap());

    let payload = row["payload"].as_str().unwrap();
    worker.socket.send(framed(channel, payload)).await.unwrap();
    let still_here = corpus["still_here"].as_str().unwrap();
    let more = match channel {
        Some(_) => framed(Some(CHANNEL_DATA), still_here),
        None => Message::Text(still_here.into()),
    };
    // It may be cut off already.
    let _ = worker.socket.send(more).await;
    let mut seen = Vec::new();
    let mut closed = Value::Null;
    loop {
        let frame = viewer.next().await;
        if frame
            .get("type")
            .is_some_and(|kind| kind == "worker_disconnected")
        {
            closed = worker
                .end()
                .await
                .map_or(Value::Null, |(code, _)| code.into());
            break;
        }
        if frame.get("data").is_some_and(|data| data == still_here) {
            break;
        }
        seen.push(Value::Object(frame));
    }
    json!({"name": row["name"], "payload": payload, "closed": closed, "viewer": seen})
}

#[tokio::test]
async fn one_bad_frame_ends_nothing() {
    let corpus = golden("workerframes");
    let mut differ = Vec::new();
    for (section, channel, count) in [
        ("worker", None, 19),
        ("tunnel_http", Some(CHANNEL_HTTP), 21),
        ("tunnel_control", Some(CHANNEL_CONTROL), 12),
    ] {
        let rows = corpus[section].as_array().unwrap();
        assert_eq!(rows.len(), count, "{section}");
        for row in rows {
            let got = replay(&corpus, row, channel).await;
            let mut row = row.clone();
            for frame in row["viewer"].as_array_mut().unwrap() {
                if frame["type"] == "hijack_state" {
                    // A field without a value is left out here.
                    frame.as_object_mut().unwrap().retain(|_, v| !v.is_null());
                }
            }
            if got != row {
                let (closed, viewer) = (&got["closed"], &got["viewer"]);
                differ.push(format!("{section}: {}: {closed} {viewer}", row["name"]));
            }
        }
    }
    assert!(differ.is_empty(), "{differ:#?}");
}
