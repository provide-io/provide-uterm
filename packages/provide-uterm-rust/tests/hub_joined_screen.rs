// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Replay the shared joining, replacement and late-answer scenarios.

#![cfg(test)]

mod hub_kit;

use std::collections::BTreeMap;
use std::sync::Arc;

use hub_kit::{browser, cases, golden, kit, object, Wire, NOW};
use provide_uterm::hub::{BrowserConn, Role};
use serde_json::{json, Value};

#[tokio::test]
async fn joined_screen() {
    let rows = golden("joinedscreen");
    let scenarios = cases(&rows, "scenarios");
    assert_eq!(scenarios.len(), 10);
    for case in scenarios {
        let kit = kit();
        let hub = &kit.hub;
        let (mut worker, mut wire) = kit.worker("w").await;
        let screen = |text: &Value| object(json!({"type":"snapshot","screen":text}));
        hub.commit_snapshot_event("w", &screen(&rows["first"]), &worker)
            .unwrap();
        let mut people = BTreeMap::<&str, (BrowserConn, Arc<Wire>)>::new();
        let mut questions = Vec::<String>::new();
        let mut now = NOW;
        for step in cases(case, "steps") {
            let mut shown = json!({});
            if let Some(name) = step["joins"].as_str() {
                let (ws, out) = browser();
                let joined = hub
                    .register_browser("w", &ws, Role::Admin, true)
                    .await
                    .unwrap();
                shown[name] = json!([["snapshot", joined.initial_snapshot.unwrap()["screen"]]]);
                hub.request_screen_for("w", &ws).await;
                hub.activate_browser_broadcasts("w", &ws).await;
                people.insert(name, (ws, out));
            } else if let Some(name) = step["leaves"].as_str() {
                let (ws, _) = people.remove(name).unwrap();
                hub.cleanup_browser_disconnect("w", &ws, false)
                    .await
                    .unwrap();
            } else if let Some(name) = step["hijacks"].as_str() {
                hub.try_acquire_ws_hijack("w", &people[name].0)
                    .await
                    .unwrap();
            } else if let Some(seconds) = step["seconds"].as_f64() {
                now += seconds;
                kit.clock.set_monotonic(now);
            } else if step["worker_again"] == true {
                (worker, wire) = kit.worker("w").await;
            } else if let Some(data) = step["output"].as_str() {
                let frame = object(json!({"type":"term","data":data}));
                hub.broadcast("w", &frame).await.unwrap();
                hub.append_event("w", "term", frame);
            } else {
                let id = &step["answers"];
                let answer = id.as_u64().map_or_else(
                    || id.as_str(),
                    |index| Some(questions[usize::try_from(index).unwrap()].as_str()),
                );
                hub.receive_snapshot("w", &worker, &screen(&step["screen"]), answer)
                    .await
                    .unwrap();
            }
            let before = questions.len();
            for frame in wire.take() {
                if frame["type"] == "snapshot_req" {
                    let id = frame["req_id"].as_str().unwrap().to_owned();
                    assert!(id.starts_with("join:") && !questions.contains(&id));
                    questions.push(id);
                }
            }
            for (name, (_, out)) in &people {
                for frame in out.take() {
                    assert!(!frame.contains_key("req_id"));
                    let (kind, key) = match frame["type"].as_str().unwrap() {
                        "data" => ("term", "data"),
                        "snapshot" => ("snapshot", "screen"),
                        _ => continue,
                    };
                    if shown[*name].is_null() {
                        shown[*name] = json!([]);
                    }
                    shown[*name]
                        .as_array_mut()
                        .unwrap()
                        .push(json!([kind, frame[key]]));
                }
            }
            let state = kit.state("w");
            assert_eq!(step["asked"], questions.len() - before, "{step}");
            assert_eq!(step["shown"], shown, "{step}");
            assert_eq!(
                step["last"],
                state.last_snapshot.unwrap()["screen"],
                "{step}"
            );
            assert_eq!(step["events"], state.event_seq, "{step}");
        }
    }
}
