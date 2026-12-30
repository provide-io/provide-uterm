// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! The type `shell` on the server that `uterm server` runs: a demonstration,
//! by whichever door it is asked for, and never a program.
//!
//! The one test here asks whether this process has a child, so that nothing
//! that starts one belongs in this file.

#![cfg(unix)]
// Reason: a test asserts by panicking.
#![allow(clippy::expect_used, clippy::panic)]

mod hosted_kit;

use futures_util::{SinkExt as _, StreamExt as _};
use hosted_kit::{until, within, Home, Hosted};
use provide_uterm::controlchannel::{encode_control_frame, Chunk, Decoder, DecoderOptions};
use rustix::io::Errno;
use rustix::process::{waitpid, WaitOptions};
use serde_json::{json, Map, Value};
use tokio_tungstenite::tungstenite::Message;

/// What a program would be asked for with, and what a terminal of one is.
const REFUSED: [(&str, &str); 3] = [("command", "/usr/bin/true"), ("cwd", "/"), ("cols", "100")];

/// Whether this process has started any other, be it one that has ended since.
fn has_a_child() -> bool {
    !matches!(waitpid(None, WaitOptions::NOHANG), Err(Errno::CHILD))
}

async fn ask(server: &Hosted, method: &str, path: &str, body: Value) -> Value {
    let (status, answer) = server.call(method, path, Some(body)).await;
    assert_eq!(status, 200, "{method} {path}: {answer}");
    answer
}

async fn screen(server: &Hosted, id: &str) -> String {
    let path = format!("/api/sessions/{id}/snapshot");
    let (_, shown) = server.call("GET", &path, None).await;
    shown["screen"].as_str().unwrap_or_default().to_owned()
}

/// Waits until the demonstration is on the screen of `id`.
async fn demonstrates(server: &Hosted, id: &str) {
    until("the demonstration", || async {
        let screen = screen(server, id).await;
        screen.contains("Session online.") && screen.contains("mode: Shared input")
    })
    .await;
}

fn id_of(made: &Value) -> &str {
    made["session_id"].as_str().expect("an id")
}

/// Whoever watches is sent screens and no output, and the hub hears of a mode
/// that is typed.
async fn is_seen_and_typed_into(server: &Hosted, id: &str) {
    let path = format!("/ws/browser/{id}/term");
    let mut browser = server.websocket(&path, &server.token).await;
    let input = json!({"type": "input", "data": "/mode hijack\r"});
    let mut typed = false;
    let mut decoder = Decoder::new(DecoderOptions::default());
    let watching = async {
        let (mut announced, mut shown) = (false, false);
        while !(announced && shown) {
            let message = browser.next().await.expect("open").expect("a message");
            let Message::Text(text) = message else {
                continue;
            };
            for chunk in decoder.feed(&text).expect("frames") {
                let Chunk::Control(frame) = chunk else {
                    panic!("output: {chunk:?}");
                };
                assert_ne!(frame["type"], "term", "{frame:?}");
                let screen = frame.get("screen").and_then(Value::as_str);
                shown |= screen.is_some_and(|screen| screen.contains("One person at a time"));
                let mode = frame.get("input_mode").and_then(Value::as_str);
                announced |= frame["type"] == "hijack_state" && mode == Some("hijack");
            }
            if !std::mem::replace(&mut typed, true) {
                let frame: &Map<String, Value> = input.as_object().expect("an object");
                let frame = Message::text(encode_control_frame(frame));
                browser.send(frame).await.expect("sent");
            }
        }
    };
    within(watching).await;
}

#[tokio::test]
async fn a_shell_is_the_demonstration_at_every_door() {
    let home = Home::new();
    // Without any session of its own the server has the default one.
    let server = home.serve("").await;
    demonstrates(&server, "provide-shell").await;
    is_seen_and_typed_into(&server, "provide-shell").await;

    let made = json!({"session_id": "made", "connector_type": "shell"});
    ask(&server, "POST", "/api/sessions", made).await;
    ask(&server, "POST", "/api/sessions/made/connect", json!({})).await;
    demonstrates(&server, "made").await;

    let quick = json!({"connector_type": "shell"});
    let quick = ask(&server, "POST", "/api/connect", quick).await;
    demonstrates(&server, id_of(&quick)).await;

    let profile = json!({"name": "p", "connector_type": "shell"});
    let profile = ask(&server, "POST", "/api/profiles", profile).await;
    let profile = profile["profile_id"].as_str().expect("an id");
    let connect = format!("/api/profiles/{profile}/connect");
    let opened = ask(&server, "POST", &connect, json!({})).await;
    demonstrates(&server, id_of(&opened)).await;

    for (key, value) in REFUSED {
        let refusal = format!("unknown shell connector_config keys: ['{key}']");
        let changed = json!({"connector_config": {key: value}});
        let changed = server.call("PATCH", "/api/sessions/made", Some(changed));
        let (status, answer) = changed.await;
        assert_eq!(status, 422, "{answer}");
        assert!(answer.to_string().contains(&refusal), "{answer}");

        let id = format!("with-{key}");
        let made = json!({
            "session_id": id, "connector_type": "shell", "auto_start": true,
            "connector_config": {key: value},
        });
        ask(&server, "POST", "/api/sessions", made).await;
        let path = format!("/api/sessions/{id}");
        until("it is refused", || async {
            let (_, status) = server.call("GET", &path, None).await;
            status["connected"] == false && status["last_error"] == refusal
        })
        .await;
        // The keys of a quick connect are the connector's.
        let quick = json!({"connector_type": "shell", key: value});
        let (_, quick) = server.call("POST", "/api/connect", Some(quick)).await;
        assert_ne!(quick["connected"], true, "{quick}");
    }
    server.stop().await;
    assert!(!has_a_child());
    // It would have been seen.
    let mut child = std::process::Command::new("true").spawn().expect("run");
    assert!(has_a_child());
    let _ = child.wait();
}
