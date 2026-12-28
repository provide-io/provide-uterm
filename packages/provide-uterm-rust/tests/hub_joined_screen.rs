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

#[test]
fn screen_timeout_policy_is_strict() {
    use provide_uterm::serverconfig::UtermServerConfig;
    let read = |value: Value| {
        UtermServerConfig::from_value(&provide_uterm::serverconfig::ConfigValue::from(&value))
    };
    assert_eq!(
        read(json!({})).unwrap().to_value().to_json().unwrap()["join_screen_timeout"],
        "keep"
    );
    for mode in ["keep", "retry", "warn"] {
        let value = read(json!({"join_screen_timeout":mode}))
            .unwrap()
            .to_value()
            .to_json()
            .unwrap();
        assert_eq!(value["join_screen_timeout"], mode);
    }
    for mode in [json!(null), json!(false), json!("Retry"), json!("")] {
        assert!(read(json!({"join_screen_timeout":mode})).is_err());
    }
}

#[tokio::test(start_paused = true)]
async fn one_timeout_per_waiting_group() {
    use provide_uterm::serverconfig::{ConfigValue, UtermServerConfig};
    let corpus = golden("joinscreentimeout");
    let limit = std::time::Duration::from_secs(corpus["seconds"].as_u64().unwrap());
    assert_eq!(limit.as_secs(), 5);
    for case in cases(&corpus, "cases") {
        let config = ConfigValue::from(&json!({"join_screen_timeout":case["mode"]}));
        let mode = UtermServerConfig::from_value(&config)
            .unwrap()
            .join_screen_timeout;
        for finish in ["timeout", "answer", "replace", "leave"] {
            let kit = hub_kit::kit_with(|c| c.join_screen_timeout = mode);
            let hub = &kit.hub;
            let (worker, wire) = kit.worker("w").await;
            let (_, observer) = kit.browser("w", Role::Admin).await;
            let (first, a) = kit.browser("w", Role::Admin).await;
            let (second, b) = kit.browser("w", Role::Admin).await;
            hub.request_screen_for("w", &first).await;
            hub.request_screen_for("w", &second).await;
            let sent = wire.take();
            assert_eq!(sent.len(), 1);
            let request = sent[0]["req_id"].as_str().unwrap();
            match finish {
                "answer" => hub
                    .receive_snapshot(
                        "w",
                        &worker,
                        &object(json!({"type":"snapshot","screen":"done"})),
                        Some(request),
                    )
                    .await
                    .unwrap(),
                "replace" => {
                    kit.worker("w").await;
                }
                "leave" => {
                    for ws in [&first, &second] {
                        hub.cleanup_browser_disconnect("w", ws, false)
                            .await
                            .unwrap();
                    }
                }
                _ => {}
            }
            tokio::time::advance(
                limit
                    .checked_sub(std::time::Duration::from_millis(1))
                    .unwrap(),
            )
            .await;
            tokio::task::yield_now().await;
            assert_eq!(wire.of_type("snapshot_req").len(), 0);
            assert_eq!(a.of_type("error").len(), 0);
            tokio::time::advance(std::time::Duration::from_millis(1)).await;
            tokio::task::yield_now().await;
            let asks = wire.of_type("snapshot_req");
            let expected = if finish == "timeout" {
                case["asked"].as_u64().unwrap()
            } else {
                0
            };
            assert_eq!(asks.len() as u64, expected, "{finish} {case}");
            for ask in asks {
                assert_ne!(ask["req_id"], request);
            }
            let warned = finish == "timeout" && case["warned"] == true;
            for out in [a, b] {
                let errors = out.of_type("error");
                assert_eq!(errors.len(), usize::from(warned));
                if warned {
                    assert_eq!(json!(errors[0]), corpus["warning"]);
                }
            }
            assert_eq!(observer.of_type("error").len(), 0);
            tokio::time::advance(limit * 2).await;
            tokio::task::yield_now().await;
            assert_eq!(wire.of_type("snapshot_req").len() as u64, expected);
        }
    }
}
