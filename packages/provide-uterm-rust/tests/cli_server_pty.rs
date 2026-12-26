// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! The type `pty` on the server that `uterm server` runs: a program of the
//! server's machine, for the admin of the development token. Who else may not
//! have one is in `server_host_programs.rs`.

#![cfg(unix)]
// Reason: a test asserts by panicking.
#![allow(clippy::expect_used, clippy::panic)]

mod hosted_kit;

use hosted_kit::{until, Home, Hosted};
use serde_json::{json, Value};

async fn ask(server: &Hosted, method: &str, path: &str, body: Value) -> Value {
    let (status, answer) = server.call(method, path, Some(body)).await;
    assert_eq!(status, 200, "{method} {path}: {answer}");
    answer
}

/// Types `line` into session `id`, under a lease of its own.
async fn types(server: &Hosted, id: &str, line: &str) {
    let mode = json!({"input_mode": "hijack"});
    ask(server, "POST", &format!("/api/sessions/{id}/mode"), mode).await;
    let lease = json!({"owner": "ann", "lease_s": 60});
    let held = ask(
        server,
        "POST",
        &format!("/worker/{id}/hijack/acquire"),
        lease,
    )
    .await;
    let lease = held["hijack_id"].as_str().expect("a lease");
    let path = format!("/worker/{id}/hijack/{lease}");
    let keys = json!({"keys": format!("{line}\r")});
    ask(server, "POST", &format!("{path}/send"), keys).await;
    ask(server, "POST", &format!("{path}/release"), json!({})).await;
}

async fn shows(server: &Hosted, id: &str, wanted: &str) {
    let path = format!("/api/sessions/{id}/snapshot");
    until(wanted, || async {
        let (_, shown) = server.call("GET", &path, None).await;
        let screen = shown["screen"].as_str();
        screen.is_some_and(|screen| screen.contains(wanted))
    })
    .await;
}

#[tokio::test]
async fn an_admin_runs_a_program_at_every_door() {
    let home = Home::new();
    let server = home.serve(hosted_kit::NO_SESSIONS).await;
    let program = json!({"command": "/bin/sh", "cols": 100, "rows": 30});
    let made = json!({
        "session_id": "made", "connector_type": "pty", "connector_config": program,
        "auto_start": true,
    });
    ask(&server, "POST", "/api/sessions", made).await;
    until("it runs", || async {
        let (_, status) = server.call("GET", "/api/sessions/made", None).await;
        status["connected"] == true
    })
    .await;
    types(&server, "made", "echo made-$((6 * 7)) $(stty size)").await;
    shows(&server, "made", "made-42 30 100").await;

    let quick = json!({"connector_type": "pty", "command": "/bin/sh"});
    let quick = ask(&server, "POST", "/api/connect", quick).await;
    let quick = quick["session_id"].as_str().expect("an id");
    types(&server, quick, "echo quick-$((6 * 7))").await;
    shows(&server, quick, "quick-42").await;

    let changed = json!({"connector_config": {
        "command": "/bin/sh", "args": ["-c", "echo other-$((6 * 7)); exec cat"],
    }});
    ask(&server, "PATCH", "/api/sessions/made", changed).await;
    ask(&server, "POST", "/api/sessions/made/restart", json!({})).await;
    shows(&server, "made", "other-42").await;

    let padded = json!({"session_id": "padded", "connector_type": " pty "});
    let (status, answer) = server.call("POST", "/api/sessions", Some(padded)).await;
    assert_eq!(status, 422, "{answer}");
    server.stop().await;
}
