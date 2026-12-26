// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! A login that PAM tells `uterm server` of: the session the server opens for
//! it, and what another server shows of that.
//!
//! Only root can run a program as somebody else, so what is tested depends on
//! who runs this.

#![cfg(unix)]
// Reason: a test asserts by panicking.
#![allow(clippy::expect_used, clippy::panic)]

mod hosted_kit;

use futures_util::StreamExt as _;
use hosted_kit::{until, within, Home, Hosted};
use serde_json::{json, Value};
use tokio::io::AsyncWriteExt as _;
use tokio::net::{TcpStream, UnixStream};
use tokio_tungstenite::WebSocketStream;

const ID: &str = "pam-nobody-3";

async fn tell(home: &Home, event: &str) {
    let login = json!({
        "event": event, "username": "nobody", "tty": "/dev/pts/3", "pid": 4242, "mode": "notify",
    });
    let socket = home.path().join("pam.sock");
    let mut stream = UnixStream::connect(socket).await.expect("connected");
    let line = format!("{login}\n");
    stream.write_all(line.as_bytes()).await.expect("told");
}

/// The session on `server` whose id starts with `id`.
async fn session(server: &Hosted, id: &str) -> Option<Value> {
    let (_, sessions) = server.call("GET", "/api/sessions", None).await;
    let mut sessions = sessions.as_array().expect("a list").iter();
    let is_it = |one: &&Value| {
        one["session_id"]
            .as_str()
            .is_some_and(|x| x.starts_with(id))
    };
    sessions.find(is_it).cloned()
}

async fn shows(server: &Hosted, id: &str, wanted: &str) {
    let path = format!("/api/sessions/{id}/snapshot");
    until(wanted, || async {
        let (_, shown) = server.call("GET", &path, None).await;
        shown["screen"].as_str().is_some_and(|s| s.contains(wanted))
    })
    .await;
}

/// Reads on until a browser was sent `wanted`.
async fn told(browser: &mut WebSocketStream<TcpStream>, wanted: &str) {
    let mut all = String::new();
    let reading = async {
        while !all.contains(wanted) {
            let message = browser.next().await.expect("open").expect("a message");
            all += message.to_text().unwrap_or_default();
        }
    };
    within(reading).await;
}

#[tokio::test]
async fn a_login_gets_a_terminal_of_its_user() {
    let is_root = rustix::process::geteuid().is_root();
    let (there, here) = (Home::new(), Home::new());
    let far = there.serve("").await;
    let more = format!(
        "[pam]\nauto_session = true\nauto_session_command = \"/bin/sh\"\n\
         notify_socket = \"{}/pam.sock\"\nrequire_peer_uids = [{}]\n\
         relay_url = \"{}\"\nrelay_token = \"{}\"\n",
        here.path().display(),
        rustix::process::geteuid().as_raw(),
        far.url,
        far.token,
    );
    let near = here.serve(&more).await;
    until("the socket", || async {
        here.path().join("pam.sock").exists()
    })
    .await;
    tell(&here, "open").await;

    if is_root {
        until("the program", || async {
            session(&near, ID)
                .await
                .is_some_and(|s| s["connected"] == true)
        })
        .await;
        let mut tunnel = Value::Null;
        until("the tunnel", || async {
            session(&far, "tunnel-").await.is_some()
        })
        .await;
        if let Some(found) = session(&far, "tunnel-").await {
            tunnel = found["session_id"].clone();
        }
        let tunnel = tunnel.as_str().expect("an id");
        // A tunnel is watched; the server draws no screen of it.
        let watched = format!("/ws/browser/{tunnel}/term");
        let mut watcher = far.websocket(&watched, &far.token).await;
        let lease = json!({"owner": "ann", "lease_s": 60});
        let path = format!("/worker/{ID}/hijack/acquire");
        let (status, lease) = near.call("POST", &path, Some(lease)).await;
        assert_eq!(status, 200, "{lease}");
        let lease = lease["hijack_id"].as_str().expect("a lease");
        let path = format!("/worker/{ID}/hijack/{lease}/send");
        let keys = json!({"keys": "echo $(id -un)-$((6 * 7))\r"});
        let (status, sent) = near.call("POST", &path, Some(keys)).await;
        assert_eq!(status, 200, "{sent}");
        shows(&near, ID, "nobody-42").await;
        told(&mut watcher, "nobody-42").await;
    } else {
        until("the refusal", || async {
            let made = session(&near, ID).await;
            made.is_some_and(|made| {
                let error = made["last_error"].as_str().unwrap_or_default();
                error.contains("cannot drop privileges") && made["connected"] == false
            })
        })
        .await;
    }
    let made = session(&near, ID).await.expect("made");
    assert_eq!(made["connector_type"], "pty");
    tell(&here, "close").await;
    until("the end", || async { session(&near, ID).await.is_none() }).await;
    near.stop().await;
    far.stop().await;
}
