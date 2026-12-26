// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! A browser that does not read, on a real socket: nobody else waits for it,
//! and it is shown the last screen once it reads again. What is sent to it in
//! detail is tested beside the outbox.

#![cfg(test)]

mod server_support;
mod server_ws_kit;

use std::time::{Duration, Instant};

use serde_json::json;
use server_support::object;
use server_ws_kit::{browser, events, eventually, hub, worker, Setup};

const LINES: usize = 80;
/// More than the connection itself holds, with so many lines.
const WIDTH: usize = 256 * 1024;

#[tokio::test]
async fn a_browser_that_does_not_read_holds_up_nobody_else() {
    let server = Setup::new().start().await;
    let mut worker = worker(&server, "s").await;
    let screen = json!({"type": "snapshot", "screen": "the last screen"});
    worker.send(screen).await;
    eventually("the snapshot", || !events(&server, "s").is_empty()).await;
    let (mut slow, _) = browser(&server, "s", &server.tokens.viewer).await;
    let (mut quick, _) = browser(&server, "s", &server.tokens.viewer).await;
    let join = worker.until("snapshot_req").await;
    worker
        .send(json!({"type":"snapshot","screen":"the last screen","req_id":join["req_id"]}))
        .await;
    for peer in [&mut slow, &mut quick] {
        peer.until("snapshot").await;
        peer.until("snapshot").await;
    }
    let hub = hub(&server);
    let began = Instant::now();
    let filler = ".".repeat(WIDTH);
    let print = async {
        for line in 0..LINES {
            let data = format!("line {line} {filler}");
            let output = object(json!({"type": "term", "data": data}));
            hub.broadcast("s", &output).await.unwrap();
        }
    };
    let last = format!("line {} ", LINES - 1);
    let watch = async {
        while !quick.until("term").await["data"]
            .as_str()
            .unwrap()
            .starts_with(&last)
        {}
    };
    tokio::join!(print, watch);
    // One send that waits for the slow one would take five seconds.
    let took = began.elapsed();
    assert!(took < Duration::from_secs(4), "held up for {took:?}");

    let mut lines = 0;
    loop {
        let frame = slow.until_any(&["term", "snapshot"]).await;
        if frame["type"] == "term" {
            lines += 1;
        } else if lines > 0 {
            assert_eq!(frame["screen"], "the last screen");
            break;
        }
    }
    assert!(lines < LINES, "nothing was dropped");
    let refresh = worker.until("snapshot_req").await;
    assert_ne!(refresh["req_id"], join["req_id"]);
    assert!(refresh["req_id"].as_str().unwrap().starts_with("join:"));
    // It is still there, and follows again.
    worker.send(json!({"type": "term", "data": "more"})).await;
    assert_eq!(slow.until("term").await["data"], "more");
    server.stop().await;
}
