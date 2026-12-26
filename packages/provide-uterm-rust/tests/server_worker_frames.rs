// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! The reference's corpus of a worker's frames that nobody can read: one bad
//! frame ends neither the worker nor its viewers.

#![cfg(test)]

mod server_support;
mod server_ws_kit;

use futures_util::SinkExt as _;
use provide_uterm::hub::Clock as _;
use provide_uterm::tunnelclient::{
    encode_frame, CHANNEL_CONTROL, CHANNEL_DATA, CHANNEL_HTTP, FLAG_DATA,
};
use serde_json::{json, Value};
use server_support::{golden, WORKER_TOKEN};
use server_ws_kit::{browser, events, eventually, hub, Peer, Setup};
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

/// What a viewer is shown of the output of a tunnel, in one piece, and what the
/// events keep of it.
async fn output_of(corpus: &Value, row: &Value) -> (String, String) {
    let chars = usize::try_from(corpus["event_chars"].as_u64().unwrap()).unwrap();
    let setup = Setup::new().hub(move |hub| hub.max_event_data_chars = chars);
    let server = setup.start().await;
    let agent = server.websocket("/tunnel/s", WORKER_TOKEN).await.unwrap();
    let mut agent = Peer::new(agent);
    let hub = hub(&server);
    eventually("the agent is there", || hub.has_worker_socket("s")).await;
    let (mut viewer, _) = browser(&server, "s", &server.tokens.operator).await;
    let _ = viewer.heard().await;
    for frame in row["frames"].as_array().unwrap() {
        let number = |key: &str| u8::try_from(frame[key].as_u64().unwrap()).unwrap();
        let data = hex::decode(frame["hex"].as_str().unwrap()).unwrap();
        let message = encode_frame(number("channel"), &data, number("flags"));
        agent
            .socket
            .send(Message::Binary(message.into()))
            .await
            .unwrap();
    }
    let still_here = corpus["still_here"].as_str().unwrap();
    if row["ends"] == true {
        agent.socket.close(None).await.unwrap();
    } else {
        let control = r#"{"type":"open","input_mode":"open"}"#;
        let more = [
            framed(Some(CHANNEL_CONTROL), control),
            framed(Some(CHANNEL_DATA), still_here),
        ];
        for message in more {
            agent.socket.send(message).await.unwrap();
        }
    }
    let mut shown = String::new();
    loop {
        let frame = viewer.next().await;
        if frame["type"] != "term" {
            // The next thing a viewer is told that is no output.
            break;
        }
        shown += frame["data"].as_str().unwrap();
    }
    let events = events(&server, "s").into_iter();
    let kept = events.filter(|(kind, _)| kind == "term");
    let kept: String = kept
        .map(|(_, data)| data["data"].as_str().unwrap().to_owned())
        .collect();
    let kept = kept.trim_end_matches(still_here).to_owned();
    drop((agent, viewer));
    server.stop().await;
    (shown, kept)
}

#[tokio::test]
async fn a_character_may_begin_in_one_frame_and_end_in_the_next() {
    let corpus = golden("workerframes");
    let rows = corpus["tunnel_data"].as_array().unwrap();
    assert_eq!(rows.len(), 27);
    let mut differ = Vec::new();
    for row in rows {
        let (shown, kept) = output_of(&corpus, row).await;
        if row["shown"] != shown || row["kept"] != kept {
            differ.push(format!("{}: {shown:?} {kept:?} for {row}", row["name"]));
        }
    }
    assert!(differ.is_empty(), "{differ:#?}");
}

/// How a connection that is not the worker's any more is closed, at both doors.
#[tokio::test]
async fn an_inactive_connection_is_told_why() {
    let corpus = golden("hub_connection");
    let rows = corpus["inactive"].as_array().unwrap();
    assert_eq!(rows.len(), 3);
    for path in ["/ws/worker/s/term", "/tunnel/s"] {
        for row in rows {
            let server = Setup::new().start().await;
            let hub = hub(&server);
            let first = server.websocket(path, WORKER_TOKEN).await.unwrap();
            let mut first = Peer::new(first);
            eventually("the worker is there", || hub.has_worker_socket("s")).await;
            let viewer = if row["known"] == true {
                Some(browser(&server, "s", &server.tokens.operator).await)
            } else {
                None
            };
            let second = if row["stands"].is_null() {
                assert!(hub.disconnect_worker("s").await.unwrap());
                None
            } else {
                Some(server.websocket(path, WORKER_TOKEN).await.unwrap())
            };
            let (code, reason) = first.end().await.unwrap();
            let closed = json!([{"code": code, "reason": reason}]);
            assert_eq!(closed, row["closed"], "{path}: {}", row["name"]);
            drop((viewer, second));
            server.stop().await;
        }
    }
}

/// What keeps a session that nobody watches from being disconnected.
#[tokio::test]
async fn what_counts_as_activity() {
    let corpus = golden("workerframes");
    let rows = corpus["activity"].as_array().unwrap();
    assert_eq!(rows.len(), 10);
    for row in rows {
        let (setup, clock) = Setup::new().manual_clock();
        clock.set_monotonic(5.0);
        let server = setup.start().await;
        let hub = hub(&server);
        let (mut viewer, _) = browser(&server, "s", &server.tokens.operator).await;

        let is_tunnel = row["door"] == "tunnel";
        let path = if is_tunnel {
            "/tunnel/s"
        } else {
            "/ws/worker/s/term"
        };
        clock.set_monotonic(6.0);
        let agent = server.websocket(path, WORKER_TOKEN).await.unwrap();
        let mut agent = Peer::new(agent);
        viewer.until("worker_connected").await;
        if let Some(sent) = row["sent"].as_str() {
            clock.set_monotonic(7.0);
            // What comes behind it is told to the viewer, and is no activity.
            let messages = if is_tunnel {
                let open = r#"{"type":"open","input_mode":"open"}"#;
                let sent = hex::decode(sent).unwrap();
                [
                    Message::Binary(sent.into()),
                    framed(Some(CHANNEL_CONTROL), open),
                ]
            } else {
                let hello = r#"{"type":"worker_hello","input_mode":"open"}"#;
                [Message::Text(sent.into()), framed(None, hello)]
            };
            for message in messages {
                agent.socket.send(message).await.unwrap();
            }
            viewer.until("hijack_state").await;
        }
        let state = hub.registry().get("s").unwrap();
        let counts = state.last_activity_at >= clock.monotonic();
        assert_eq!(json!(counts), row["counts"], "{row}");
        drop((agent, viewer));
        server.stop().await;
    }
}
