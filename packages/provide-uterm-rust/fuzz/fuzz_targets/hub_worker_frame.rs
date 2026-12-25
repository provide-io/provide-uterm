// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Frames from a worker: stored, recorded, redacted and passed on to a browser
//! that is starting up and one that is not.

#![no_main]

use std::sync::{Arc, LazyLock};

use libfuzzer_sys::fuzz_target;
use provide_uterm::hub::{
    snapshot_matches, BrowserConn, DefaultRulesOutputPolicyGate, Role, SocketError, TermHub,
    TermHubConfig, WorkerConn, WorkerSocket,
};
use serde_json::{json, Value};
use tokio::runtime::{Builder, Runtime};

const KINDS: [&str; 5] = ["snapshot", "term", "analysis", "annotation", "http_req"];

struct Sink;

#[async_trait::async_trait]
impl WorkerSocket for Sink {
    async fn send_text(&self, _: &str) -> Result<(), SocketError> {
        Ok(())
    }
}

/// One hub for all runs: compiling its rules takes far longer than a run.
static HUB: LazyLock<(Runtime, TermHub)> = LazyLock::new(|| {
    let runtime = Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("a runtime");
    let hub = TermHub::new(TermHubConfig {
        output_policy_gate: Some(Arc::new(DefaultRulesOutputPolicyGate)),
        event_deque_maxlen: 4,
        ..TermHubConfig::default()
    })
    .expect("a hub");
    (runtime, hub)
});

fuzz_target!(|frames: Vec<(u8, &str)>| {
    let (runtime, hub) = &*HUB;
    runtime.block_on(async {
        let worker = WorkerConn::new(Sink);
        hub.register_worker("w", &worker, false)
            .await
            .expect("a worker");
        let starting = BrowserConn::recipient(None);
        let started = BrowserConn::recipient(None);
        for (ws, defer) in [(&starting, true), (&started, false)] {
            hub.register_browser("w", ws, Role::Viewer, defer)
                .await
                .expect("a browser");
        }
        for (kind, text) in frames {
            let kind = KINDS[usize::from(kind) % KINDS.len()];
            let nested = serde_json::from_str(text).unwrap_or_else(|_| Value::from(text));
            let frame = json!({
                "type": kind, "data": text, "screen": text, "raw_tail": nested,
                "formatted": nested, "raw": nested, "prompt_detected": nested,
            });
            let Value::Object(frame) = frame else {
                continue;
            };
            if kind == "snapshot" {
                let committed = hub
                    .commit_snapshot_event("w", &frame, &worker)
                    .expect("a commit");
                hub.broadcast_snapshot("w", &committed, &worker)
                    .await
                    .expect("a broadcast");
            } else {
                let event = hub.append_event("w", kind, frame.clone());
                assert!(event["seq"].as_u64().is_some_and(|seq| seq > 0));
                hub.broadcast("w", &frame).await.expect("a broadcast");
            }
            let _ = snapshot_matches(Some(&frame), Some("sh"), None);
        }
        assert!(hub.get_recent_events("w", 500).len() <= 4);
        hub.activate_browser_broadcasts("w", &starting).await;
        let last = hub
            .get_last_snapshot("w", Some(&starting))
            .await
            .expect("a policy");
        assert!(last.is_none_or(|s| s.contains_key("event_seq")));
        for ws in [&starting, &started] {
            hub.cleanup_browser_disconnect("w", ws, false)
                .await
                .expect("a cleanup");
        }
        assert!(hub.registry().discard("w"));
    });
});
