// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Participation and private queues across browser connections.

#![cfg(test)]

mod server_support;
mod server_ws_kit;

use serde_json::{json, Value};
use server_support::token;
use server_ws_kit::{browser, Peer, Setup};

#[tokio::test]
async fn an_owner_can_release_from_another_tab() {
    let server = Setup::new().start().await;
    let (mut first, _) = browser(&server, "s", &server.tokens.admin).await;
    let (mut other, _) = browser(&server, "s", &server.tokens.admin).await;
    first.send(json!({"type":"control_request"})).await;
    let assigned = other.until("control_transfer").await;
    first.until("control_transfer").await;
    other.send(json!({"type":"control_request"})).await;
    other.send(json!({"type":"ping"})).await;
    let released = other.until_any(&["control_transfer", "pong"]).await;
    assert_eq!(released["type"], "control_transfer");
    assert_eq!(released["from_user_id"], assigned["to_user_id"]);
    assert_eq!(released["to_user_id"], "");
    server.stop().await;
}

#[tokio::test]
async fn participation_is_off_unless_the_session_enables_it() {
    let server = Setup::new()
        .config(|config| {
            config
                .sessions
                .push(server_support::session("quiet", Some("alice"), "public"));
        })
        .start()
        .await;
    let mut peer = Peer::new(
        server
            .websocket("/ws/browser/quiet/term", &server.tokens.admin)
            .await
            .unwrap(),
    );
    let hello = peer.until("hello").await;
    assert_ne!(hello.get("presence_enabled"), Some(&json!(true)));
    peer.until("hijack_state").await;
    peer.send(json!({"type":"control_request"})).await;
    peer.send(json!({"type":"ping"})).await;
    assert_eq!(peer.next().await["type"], "pong");
    server.stop().await;
}

#[tokio::test]
async fn only_the_waiting_socket_receives_its_text_after_idle() {
    let corpus = server_support::golden("deckmux_hosted");
    let cases = corpus["cases"].as_array().unwrap();
    assert_eq!(cases.len(), 2);
    for case in cases {
        private_queue(case).await;
    }
}

async fn private_queue(case: &Value) {
    let server = Setup::new()
        .config(|config| {
            let mut s = server_support::session("team", Some("alice"), "public");
            s.presence = true;
            s.auto_transfer_idle_s = 1;
            if case["queue"] == "replay" {
                s.keystroke_queue = provide_uterm::serverconfig::KeystrokeQueue::Replay;
            }
            config.sessions.push(s);
        })
        .start()
        .await;
    let (mut owner, _) = browser(&server, "team", &server.tokens.admin).await;
    let (mut other, _) = browser(&server, "team", &server.tokens.admin).await;
    let token = token("second", "admin", json!({}));
    let mut guest = Peer::new(
        server
            .websocket("/ws/browser/team/term", &token)
            .await
            .unwrap(),
    );
    let roster = guest.until("presence_sync").await;
    assert_eq!(roster["config"]["keystroke_replay_confirm"], true);
    assert_eq!(roster["config"]["auto_transfer_idle_s"], 1);
    owner.send(json!({"type":"control_request"})).await;
    guest.until("control_transfer").await;
    other.until("control_transfer").await;
    owner.until("control_transfer").await;
    guest
        .send(json!({"type":"queued_input","keys":case["keys"]}))
        .await;
    assert_eq!(
        guest.until("presence_update").await["queued_keys"],
        case["display"]
    );
    let warning = other
        .until_any(&["auto_transfer_warning", "control_transfer"])
        .await;
    assert_eq!(warning["type"], "auto_transfer_warning");
    assert_eq!(warning["seconds_remaining"], 1);
    let transfer = guest.until("control_transfer").await;
    assert_eq!(transfer["queued_keys"], case["transfer"]);
    assert_eq!(transfer["reason"], "auto_idle");
    loop {
        let message = owner.next().await;
        if let Some(keys) = message.get("queued_keys") {
            assert_eq!(keys, &case["public"]);
        }
        if message["type"] == "control_transfer" {
            break;
        }
    }
    server.stop().await;
}
