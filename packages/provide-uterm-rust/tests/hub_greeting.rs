// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! What is said in a session while a browser of it is still being greeted.

#![cfg(test)]

mod hub_kit;

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;

use hub_kit::*;
use provide_uterm::bridge::InputMode;
use provide_uterm::hub::*;
use provide_uterm::redaction::RedactionRule;
use serde_json::{json, Value};

fn term(data: &str) -> Event {
    object(json!({"type": "term", "data": data}))
}

fn snapshot(screen: &str) -> Event {
    object(json!({"type": "snapshot", "screen": screen, "ts": 1.0}))
}

#[tokio::test]
async fn startup_window() {
    let kit = kit();
    let (ws, wire) = browser();
    kit.hub
        .register_browser("w", &ws, Role::Viewer, true)
        .await
        .unwrap();
    let http = |url: &str| object(json!({"type": "http_req", "url": url, "_channel": "http"}));
    let frames = [
        http("/0"),
        snapshot("old"),
        term("lost"),
        object(json!({"type": "presence_sync"})),
        object(json!({"type": "presence_update"})),
        snapshot("new"),
        object(json!({"type": "presence_leave"})),
        object(json!({"type": "control_transfer"})),
        http("/1"),
    ];
    for frame in &frames {
        kit.hub.broadcast("w", frame).await.unwrap();
    }
    kit.hub.broadcast_hijack_state("w").await;
    assert_eq!(wire.raw().len(), 0);
    kit.hub.activate_browser_broadcasts("w", &ws).await;
    let expected = [
        "http_req",
        "presence_sync",
        "snapshot",
        "presence_leave",
        "control_transfer",
        "http_req",
        "hijack_state",
    ];
    assert_eq!(wire.types(), expected);
    assert_eq!(wire.of_type("snapshot")[0]["screen"], "new");
    kit.hub.broadcast("w", &term("live")).await.unwrap();
    assert_eq!(wire.data(), "live");
    kit.hub.activate_browser_broadcasts("w", &ws).await;
    kit.hub.activate_browser_broadcasts("w", &browser().0).await;
    assert_eq!(wire.frames().len(), expected.len() + 1);
}

#[tokio::test]
async fn a_socket_that_cannot_take_its_backlog_stays_silent() {
    let kit = kit();
    let (ws, wire) = browser();
    kit.hub
        .register_browser("w", &ws, Role::Viewer, true)
        .await
        .unwrap();
    kit.hub.broadcast("w", &snapshot("s")).await.unwrap();
    wire.die();
    kit.hub.activate_browser_broadcasts("w", &ws).await;
    kit.hub.broadcast("w", &term("x")).await.unwrap();
    assert_eq!(kit.hub.browser_count("w"), 1);
    // One that leaves first is sent nothing at all.
    let (gone, wire) = browser();
    kit.hub
        .register_browser("w", &gone, Role::Viewer, true)
        .await
        .unwrap();
    kit.hub.broadcast("w", &snapshot("s")).await.unwrap();
    kit.hub
        .cleanup_browser_disconnect("w", &gone, false)
        .await
        .unwrap();
    kit.hub.activate_browser_broadcasts("w", &gone).await;
    assert_eq!(wire.raw().len(), 0);
}

/// A browser that is still starting up must not get past the policy either.
#[tokio::test]
async fn the_startup_backlog_is_redacted() {
    let gate = Arc::new(ViewerGate::default());
    let kit = kit_with(|config| config.output_policy_gate = Some(gate.clone()));
    for (role, expected) in [(Role::Viewer, "***"), (Role::Admin, "secret")] {
        let (ws, wire) = browser();
        kit.hub
            .register_browser("w", &ws, role, true)
            .await
            .unwrap();
        kit.hub.broadcast("w", &snapshot("secret")).await.unwrap();
        kit.hub.activate_browser_broadcasts("w", &ws).await;
        assert_eq!(wire.frames()[0]["screen"], expected);
    }
    let (ws, wire) = browser();
    kit.hub
        .register_browser("w", &ws, Role::Viewer, true)
        .await
        .unwrap();
    kit.hub.broadcast("w", &snapshot("secret")).await.unwrap();
    gate.broken.store(true, Ordering::SeqCst);
    kit.hub.activate_browser_broadcasts("w", &ws).await;
    assert_eq!(wire.raw().len(), 0);
    assert_eq!(wire.closes(), [(1011, "output policy failed".to_owned())]);
}

/// The corpus's rules for each role.
struct ByRole(Value);

#[async_trait::async_trait]
impl OutputPolicyGate for ByRole {
    async fn get_redaction_rules(
        &self,
        context: &PolicyContext,
    ) -> Result<Vec<RedactionRule>, PolicyGateError> {
        let role = context.role.map_or("", Role::as_str);
        let rules = self.0[role].as_array().cloned().unwrap_or_default();
        let text = |rule: &Value, key: &str| rule[key].as_str().unwrap().to_owned();
        Ok(rules
            .iter()
            .map(|rule| RedactionRule::new(text(rule, "pattern"), text(rule, "replacement")))
            .collect())
    }
}

#[tokio::test]
async fn startup_window_golden() {
    let golden = golden("security_output");
    let rows = cases(&golden, "startup_window");
    assert_eq!(rows.len(), 6);
    for row in rows {
        let policy = row["policy"].clone();
        let kit = kit_with(|c| {
            if !policy.is_null() {
                c.output_policy_gate = Some(Arc::new(ByRole(policy)));
            }
        });
        kit.worker("w1").await;
        let (ws, wire) = browser();
        let role = if row["role"] == "admin" {
            Role::Admin
        } else {
            Role::Viewer
        };
        kit.hub
            .register_browser("w1", &ws, role, true)
            .await
            .unwrap();
        for frame in row["broadcast"].as_array().unwrap() {
            let frame = object(frame.clone());
            kit.hub.broadcast("w1", &frame).await.unwrap();
        }
        assert_eq!(wire.raw().len(), 0);
        kit.hub.activate_browser_broadcasts("w1", &ws).await;
        assert_eq!(json!(wire.frames()), row["released"], "{}", row["name"]);
    }
}

/// What a browser learns, once it is let in, of what changed since it was
/// registered.
#[tokio::test]
async fn startup_states_golden() {
    let golden = golden("security_output");
    let rows = cases(&golden, "startup_states");
    assert_eq!(rows.len(), 10);
    for row in rows {
        let kit = kit();
        let hub = &kit.hub;
        kit.worker("w1").await;
        let (driver, _) = kit.browser("w1", Role::Admin).await;
        let (late, wire) = browser();
        hub.register_browser("w1", &late, Role::Viewer, true)
            .await
            .unwrap();
        for step in row["steps"].as_array().unwrap() {
            match step.as_str().unwrap() {
                "hijack" => {
                    hub.try_acquire_ws_hijack("w1", &driver).await.unwrap();
                    hub.broadcast_hijack_state("w1").await;
                }
                "release" => {
                    hub.try_release_ws_hijack("w1", &driver).await.unwrap();
                    hub.broadcast_hijack_state("w1").await;
                }
                "open" => hub.set_input_mode("w1", InputMode::Open).await.unwrap(),
                "hijack mode" => hub.set_input_mode("w1", InputMode::Hijack).await.unwrap(),
                other => {
                    let frame = object(json!({"type": other}));
                    hub.broadcast("w1", &frame).await.unwrap();
                }
            }
        }
        assert_eq!(wire.raw().len(), 0);
        hub.activate_browser_broadcasts("w1", &late).await;
        let mut released = wire.frames();
        for frame in &mut released {
            frame.remove("ts");
            if let Some(until @ Value::Number(_)) = frame.get_mut("lease_expires_at") {
                *until = json!("a time");
            }
        }
        let mut wanted = row["released"].clone();
        for frame in wanted.as_array_mut().unwrap() {
            // A field without a value is left out here.
            frame.as_object_mut().unwrap().retain(|_, v| !v.is_null());
        }
        assert_eq!(json!(released), wanted, "{}", row["name"]);
    }
}

/// A frame that is so many characters long as it is sent, and begins with its
/// number.
fn numbered(number: usize, kind: &str, characters: usize) -> Event {
    let of = |text: String| {
        let mut frame = if kind == "term" || kind == "live" {
            return term(&text);
        } else {
            object(json!({"type": kind}))
        };
        if kind == "http_req" {
            frame.insert("_channel".to_owned(), "http".into());
        }
        frame.insert("x".to_owned(), text.into());
        frame
    };
    let head = format!("{number}|");
    let bare = encode_browser_frame(&of(head.clone())).chars().count();
    let frame = of(head + &".".repeat(characters.saturating_sub(bare)));
    let sent = encode_browser_frame(&frame).chars().count();
    assert_eq!(sent, characters.max(bare));
    frame
}

/// What a browser got, by number.
fn got(wire: &Wire) -> Value {
    let mut got = Vec::new();
    for frame in wire.frames() {
        let text = match frame["type"].as_str().unwrap() {
            "hijack_state" => {
                got.push(json!("hijack_state"));
                continue;
            }
            "data" => frame["data"].as_str().unwrap(),
            _ => frame["x"].as_str().unwrap(),
        };
        got.push(match text.split('|').next().unwrap() {
            "last" => json!("last screen"),
            number => json!(number.parse::<usize>().unwrap()),
        });
    }
    json!(got)
}

/// Everything is told in its order, up to the screen that stands for it, and no
/// more of it is held than may wait for a slow browser.
#[tokio::test]
async fn a_connecting_browser_is_told_what_was_said_meanwhile() {
    let golden = golden("slowbrowser");
    let rows = cases(&golden, "connecting");
    assert_eq!(rows.len(), 16);
    for row in rows {
        let kit = kit();
        let hub = &kit.hub;
        let (_, worker) = kit.worker("w").await;
        if row["screen"] == true {
            let last = object(json!({"type": "snapshot", "x": "last|"}));
            hub.update_last_snapshot("w", last);
        }
        let (ws, wire) = browser();
        hub.register_browser("w", &ws, Role::Viewer, true)
            .await
            .unwrap();
        let before = worker.frames().len();
        let mut is_greeted = false;
        for (number, frame) in row["frames"].as_array().unwrap().iter().enumerate() {
            let kind = frame[0].as_str().unwrap();
            if kind == "live" && !is_greeted {
                hub.activate_browser_broadcasts("w", &ws).await;
                is_greeted = true;
            }
            if kind == "hijack_state" {
                hub.broadcast_hijack_state("w").await;
                continue;
            }
            let characters = usize::try_from(frame[1].as_u64().unwrap()).unwrap();
            let frame = numbered(number, kind, characters);
            if kind == "snapshot" {
                hub.update_last_snapshot("w", frame.clone());
            }
            hub.broadcast("w", &frame).await.unwrap();
        }
        if !is_greeted {
            hub.activate_browser_broadcasts("w", &ws).await;
        }
        let closes = wire.closes();
        let closed = closes.first().map(|(code, reason)| json!([code, reason]));
        let seen = json!({
            "got": got(&wire), "closed": closed, "asked": worker.frames().len() - before,
        });
        let want = json!({"got": row["got"], "closed": row["closed"], "asked": row["asked"]});
        assert_eq!(seen, want, "{}", row["name"]);
    }
}

/// Hides `SECRET` from viewers, or cannot be asked.
struct Hides {
    fails: bool,
    asked: AtomicUsize,
}

#[async_trait::async_trait]
impl OutputPolicyGate for Hides {
    async fn get_redaction_rules(
        &self,
        context: &PolicyContext,
    ) -> Result<Vec<RedactionRule>, PolicyGateError> {
        self.asked.fetch_add(1, Ordering::SeqCst);
        if self.fails {
            return Err(PolicyGateError("down".to_owned()));
        }
        let hidden = context.role != Some(Role::Admin);
        let rule = RedactionRule::new("SECRET".to_owned(), "[X]".to_owned());
        Ok(hidden.then_some(rule).into_iter().collect())
    }
}

/// The policy is asked once for all of it, when it is told, and not for what is
/// no output.
#[tokio::test]
async fn a_connecting_browser_is_told_what_it_may_see() {
    let golden = golden("slowbrowser");
    let rows = cases(&golden, "connecting_policy");
    assert_eq!(rows.len(), 4);
    for row in rows {
        let gate = Arc::new(Hides {
            fails: row["fail"] == true,
            asked: AtomicUsize::new(0),
        });
        let kit = kit_with(|config| config.output_policy_gate = Some(gate.clone()));
        kit.worker("w").await;
        let role = if row["role"] == "admin" {
            Role::Admin
        } else {
            Role::Viewer
        };
        let (ws, wire) = browser();
        kit.hub
            .register_browser("w", &ws, role, true)
            .await
            .unwrap();
        let mut output = false;
        for frame in row["frames"].as_array().unwrap() {
            output |= frame["type"] != "http_req";
            kit.hub
                .broadcast("w", &object(frame.clone()))
                .await
                .unwrap();
        }
        assert_eq!(gate.asked.load(Ordering::SeqCst), 0, "{row}");
        kit.hub.activate_browser_broadcasts("w", &ws).await;
        assert_eq!(gate.asked.load(Ordering::SeqCst), usize::from(output));
        let told = wire.frames().into_iter().map(|frame| {
            let text = (frame["type"] == "data").then(|| frame["data"].clone());
            text.unwrap_or(Value::Object(frame))
        });
        assert_eq!(told.collect::<Value>(), row["got"], "{row}");
        assert_eq!(!wire.closes().is_empty(), row["ended"] == true, "{row}");
    }
}

/// Whoever only watches is not told of the people afterwards either.
#[tokio::test]
async fn a_connecting_onlooker_hears_nothing_of_the_people() {
    let kit = kit();
    kit.worker("w").await;
    let (ws, wire) = browser();
    wire.only_watches.store(true, Ordering::SeqCst);
    kit.hub
        .register_browser("w", &ws, Role::Viewer, true)
        .await
        .unwrap();
    for kind in ["presence_sync", "fanout_input", "status"] {
        let frame = object(json!({"type": kind}));
        kit.hub.broadcast("w", &frame).await.unwrap();
    }
    kit.hub.activate_browser_broadcasts("w", &ws).await;
    assert_eq!(wire.types(), ["status"]);
}
