// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Time is paused in the tests that wait: it moves on when all tasks do.

use std::time::Duration;

use serde_json::{json, Value};
use tokio::time::{sleep, Instant};

use super::network::serve;
use super::*;

fn connector(session_id: &str) -> UshellConnector {
    let connector = UshellConnector::new(session_id, ConnectorConfig::default());
    connector.start();
    connector
}

/// A connector whose welcome was polled.
async fn welcomed() -> UshellConnector {
    let connector = connector("s1");
    assert_eq!(connector.poll_messages().await.len(), 2);
    connector
}

fn data(frames: &[Frame]) -> Vec<&str> {
    let data = frames.iter().map(|frame| {
        assert!(frame["ts"].as_f64().unwrap() > 1.6e9);
        frame["data"].as_str().unwrap()
    });
    data.collect()
}

fn frames(texts: &[&str], fps: f64, looped: bool) -> AnimatedResult {
    AnimatedResult {
        frames: texts.iter().map(|&text| text.to_owned()).collect(),
        fps,
        looped,
    }
}

#[tokio::test]
async fn lifecycle() {
    let c = UshellConnector::new("my-id", ConnectorConfig::default());
    assert!(!c.is_connected());
    assert_eq!(c.poll_messages().await.len(), 0);
    assert_eq!(c.display_name(), "my-id");
    c.start();
    assert!(c.is_connected());
    c.stop();
    assert!(!c.is_connected());
    let named = ConnectorConfig {
        display_name: "Pretty Name".to_owned(),
        ..ConnectorConfig::default()
    };
    assert_eq!(
        UshellConnector::new("x", named).display_name(),
        "Pretty Name"
    );
}

#[tokio::test(start_paused = true)]
async fn poll_welcomes_once_then_waits() {
    let c = connector("s1");
    let start = Instant::now();
    let welcome = c.poll_messages().await;
    assert_eq!(start.elapsed(), Duration::ZERO);
    let hello: Vec<&str> = welcome[0].keys().map(String::as_str).collect();
    assert_eq!(hello, ["type", "input_mode", "ts", "protocol"]);
    assert_eq!(welcome[0]["type"], "worker_hello");
    assert_eq!(welcome[0]["input_mode"], "open");
    assert_eq!(
        welcome[0]["protocol"],
        json!({"min": 1, "max": 1, "preferred": 1})
    );
    assert_eq!(welcome[1]["type"], "term");
    assert_eq!(data(&welcome[1..]), [format!("{BANNER}{PROMPT}")]);
    assert_eq!(c.poll_messages().await.len(), 0);
    assert_eq!(start.elapsed(), POLL_DELAY);
}

#[tokio::test]
async fn input() {
    let c = connector("s1");
    assert_eq!(data(&c.handle_input("he").await), ["he"]);
    let help = c.handle_input("lp\r").await;
    assert_eq!(help.len(), 2);
    assert_eq!(data(&help)[0], "lp\r\n");
    assert!(data(&help)[1].contains("ushell commands"));
    assert_eq!(c.handle_input("\x01").await.len(), 0);
    assert_eq!(data(&c.handle_input("\x03").await), ["^C\r\n", PROMPT]);
}

#[tokio::test]
async fn extra_context_is_listed() {
    let config = ConnectorConfig {
        extra_ctx: [("MY_KEY".to_owned(), json!("hello"))].into(),
        ..ConnectorConfig::default()
    };
    let c = UshellConnector::new("s1", config);
    assert!(data(&c.handle_input("env\r").await)[1].contains("MY_KEY"));
    assert_eq!(
        c.analysis(),
        "[ushell analysis — session: s1]\nconnected: False\ncurrent_line: ''"
    );
    c.start();
    c.handle_input("it's").await;
    let analysis = c.analysis();
    assert!(
        analysis.contains("connected: True\ncurrent_line: \"it's\""),
        "{analysis}"
    );
}

#[tokio::test]
async fn snapshot() {
    let c = connector("my-session");
    for control in ["pause", "resume", "step", "bogus"] {
        assert_eq!(c.handle_control(control).len(), 0);
    }
    let requested = c.handle_control("snapshot_request");
    assert_eq!(requested.len(), 1);
    let mut snapshot = Value::Object(requested[0].clone());
    assert!(snapshot["ts"].take().as_f64().unwrap() > 1.6e9);
    let hash = snapshot["screen_hash"].take();
    // The welcome was not polled, and nothing is said of it.
    assert_eq!(
        snapshot,
        json!({
            "type": "snapshot", "screen": "", "screen_hash": null,
            "cursor": {"x": 0, "y": 0}, "cols": 80, "rows": 24,
            "cursor_at_end": true, "has_trailing_space": false,
            "prompt_detected": {"prompt_id": "ushell_prompt"}, "ts": null,
        })
    );
    assert_eq!(hash.as_str().unwrap().len(), 16);
    assert_eq!(connector("other").snapshot()["screen_hash"], hash);

    // A late viewer sees what the others see.
    c.poll_messages().await;
    let welcome = c.snapshot();
    assert_eq!(welcome["screen"], json!(format!("{BANNER}{PROMPT}")));
    assert_eq!(welcome["cursor"]["x"], json!(PROMPT.chars().count()));
    assert_ne!(welcome["screen_hash"], hash);
    c.handle_input("clear\rab").await;
    let snapshot = c.snapshot();
    assert_eq!(snapshot["screen"], json!(format!("{CLEAR_SCREEN}{PROMPT}")));
    assert_eq!(snapshot["cursor"]["x"], json!(PROMPT.chars().count() + 2));
}

#[tokio::test]
async fn clear_and_mode() {
    let c = connector("s1");
    c.handle_input("some text").await;
    assert_eq!(data(&c.clear()), [format!("{CLEAR_SCREEN}{PROMPT}")]);
    assert!(c.analysis().contains("current_line: ''"));
    for mode in ["hijack", "open"] {
        let frames = c.set_mode(crate::pty::InputMode::from_name(mode).unwrap());
        assert_eq!(frames.len(), 1);
        assert_eq!(frames[0]["input_mode"], json!(mode));
    }
}

#[tokio::test(start_paused = true)]
async fn animations_play_at_their_speed() {
    // The speed, and the time one frame takes.
    for (fps, delay) in [
        (4.0, 250),
        (0.0, 100),
        (-1.0, 100),
        (f64::NAN, 100),
        (1e9, 1),
    ] {
        let c = welcomed().await;
        c.animate(frames(&["f1", "f2"], fps, false));
        let delay = Duration::from_millis(delay);
        sleep(delay + delay / 2).await;
        assert_eq!(data(&c.poll_messages().await), ["f1"], "{fps}");
        sleep(delay).await;
        assert_eq!(data(&c.poll_messages().await), ["f2", PROMPT], "{fps}");
        let shown = c.snapshot()["screen"].as_str().unwrap().to_owned();
        assert!(shown.ends_with(&format!("f1f2{PROMPT}")), "{shown:?}");
        sleep(delay * 5).await;
        assert_eq!(c.poll_messages().await.len(), 0);
    }
}

#[tokio::test(start_paused = true)]
async fn a_new_animation_replaces_the_old() {
    let c = welcomed().await;
    c.animate(frames(&["a"], 10.0, true));
    sleep(Duration::from_millis(250)).await;
    assert_eq!(data(&c.poll_messages().await), ["a", "a"]);
    c.animate(frames(&["b"], 10.0, false));
    sleep(Duration::from_secs(1)).await;
    assert_eq!(data(&c.poll_messages().await), ["b", PROMPT]);
    // What the old one drew and nobody has seen goes with it, and so at Ctrl+C.
    c.animate(frames(&["a"], 10.0, true));
    sleep(Duration::from_millis(250)).await;
    c.animate(frames(&["b"], 10.0, true));
    sleep(Duration::from_millis(150)).await;
    assert_eq!(data(&c.handle_input("\x03").await), ["^C\r\n", PROMPT]);
    sleep(Duration::from_secs(1)).await;
    assert_eq!(c.poll_messages().await.len(), 0);
}

#[tokio::test(start_paused = true)]
async fn stop_and_drop_cancel_an_animation() {
    let c = welcomed().await;
    c.animate(frames(&["a"], 10.0, true));
    c.stop();
    sleep(Duration::from_secs(1)).await;
    c.animate(frames(&["a"], 10.0, true));
    sleep(Duration::from_secs(1)).await;
    c.start();
    assert_eq!(c.poll_messages().await.len(), 0);

    c.animate(frames(&["a"], 10.0, true));
    drop(c);
    // A task that outlived the connector would be woken by the clock.
    let tasks = tokio::runtime::Handle::current().metrics();
    sleep(Duration::from_secs(1)).await;
    assert_eq!(tasks.num_alive_tasks(), 0);
}

#[tokio::test(start_paused = true)]
async fn an_empty_loop_ends() {
    let c = welcomed().await;
    c.animate(frames(&[], 10.0, true));
    sleep(Duration::from_millis(1)).await;
    assert_eq!(data(&c.poll_messages().await), [PROMPT]);
}

/// While paused a poll returns nothing, and an animation waits rather than
/// fill memory.
#[tokio::test(start_paused = true)]
async fn flow_control_bounds_the_queue() {
    let c = welcomed().await;
    assert_eq!(c.handle_control("flow_pause").len(), 0);
    let count = MAX_PENDING_FRAMES + 10;
    let texts: Vec<String> = (0..count).map(|i| i.to_string()).collect();
    c.animate(AnimatedResult {
        frames: texts.clone(),
        fps: 1000.0,
        looped: false,
    });
    sleep(Duration::from_secs(5)).await;
    assert_eq!(c.poll_messages().await.len(), 0);
    assert_eq!(c.handle_control("flow_resume").len(), 0);
    let first = c.poll_messages().await;
    assert_eq!(first.len(), MAX_PENDING_FRAMES);
    sleep(Duration::from_secs(1)).await;
    let rest = c.poll_messages().await;
    // Nothing was dropped.
    let all = [data(&first), data(&rest)].concat();
    assert_eq!(all[..count], texts);
    assert_eq!(all[count..], [PROMPT]);
}

#[tokio::test]
async fn cast_streams_through_poll() {
    let (url, _server) = serve("200 OK", b"{\"version\":2}\n[0,\"o\",\"castframe\"]");
    let c = welcomed().await;
    let line = format!("cast --fps 1000 {url}\r");
    // The echo alone: the frames are polled.
    assert_eq!(c.handle_input(&line).await.len(), 1);
    let mut got = Vec::new();
    while got.len() < 3 {
        got.extend(c.poll_messages().await);
    }
    assert_eq!(data(&got), [CLEAR_SCREEN, "castframe", PROMPT]);
}
