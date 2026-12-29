// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Programs that came and went leave nothing open, neither in the server nor at
//! the end of `uterm share`: no descriptor, and so no terminal. One test alone,
//! since it counts what this process has.

#![cfg(unix)]
// Reason: a test asserts by panicking.
#![allow(clippy::expect_used)]

mod hosted_kit;

use std::io::Read as _;

use hosted_kit::{until, Home, Hosted, NO_SESSIONS};
use provide_uterm::tunnelclient::{PtySource as _, SpawnedPty};
use serde_json::json;

/// How many programs come and go.
const PROGRAMS: usize = 30;

/// How many descriptors this process has open, with the one that this takes.
fn open() -> usize {
    std::fs::read_dir("/dev/fd").expect("descriptors").count()
}

/// How a program of a session comes to its end.
#[derive(Clone, Copy)]
enum End {
    /// Its session is deleted while it runs.
    Deleted,
    /// It ends by itself.
    ByItself,
    /// It leaves behind another one that holds its terminal.
    LeavesOne,
}

async fn session(server: &Hosted, id: &str, end: End) {
    let script = match end {
        End::Deleted => "echo ready; exec cat",
        End::ByItself => "echo ready",
        End::LeavesOne => "sleep 60 & echo ready",
    };
    let made = json!({
        "session_id": id, "connector_type": "pty", "auto_start": true,
        "connector_config": {"command": "/bin/sh", "args": ["-c", script]},
    });
    let (status, answer) = server.call("POST", "/api/sessions", Some(made)).await;
    assert_eq!(status, 200, "{answer}");
    let path = format!("/api/sessions/{id}");
    let state = if matches!(end, End::Deleted) {
        "running"
    } else {
        "stopped"
    };
    until(state, || async {
        let (_, session) = server.call("GET", &path, None).await;
        // It is stopped before it starts, too.
        let has_begun = state == "running" || !session["stopped_at"].is_null();
        session["lifecycle_state"] == state && has_begun
    })
    .await;
    let (status, answer) = server.call("DELETE", &path, None).await;
    assert_eq!(status, 200, "{answer}");
}

fn shared(end: End) {
    let script = match end {
        End::Deleted => "echo ready; exec cat",
        _ => "echo ready",
    };
    let command = ["/bin/sh", "-c", script].map(str::to_owned);
    let program = SpawnedPty::spawn(&command).expect("started");
    let mut reader = program.reader().expect("a reader");
    let mut shown = [0; 5];
    reader.read_exact(&mut shown).expect("shown");
    assert_eq!(&shown, b"ready");
    drop(reader);
    program.close().expect("closed");
}

#[tokio::test(flavor = "multi_thread")]
async fn programs_that_came_and_went_leave_nothing_open() {
    const ENDS: [End; 3] = [End::Deleted, End::ByItself, End::LeavesOne];
    let home = Home::new();
    let server = home.serve(NO_SESSIONS).await;
    // What is opened once and kept is there after the first round.
    for (round, end) in ENDS.into_iter().enumerate() {
        session(&server, &format!("first{round}"), end).await;
        shared(end);
    }
    tokio::time::sleep(std::time::Duration::from_secs(1)).await;
    let before = open();
    for (number, end) in (0..PROGRAMS).zip(ENDS.into_iter().cycle()) {
        session(&server, &format!("s{number}"), end).await;
        shared(end);
    }
    let mut now = 0;
    for _ in 0..100 {
        now = open();
        if now <= before {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    }
    assert!(now <= before, "{now} are open, {before} were");
    server.stop().await;
}
