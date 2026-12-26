// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! The shared corpora of names, edges and of control that changes hands.

use std::collections::HashSet;

use serde_json::{json, Value};

use crate::deckmux::names::{ADJECTIVES, ANIMALS, COLORS};
use crate::deckmux::*;

const NAMES: &str = include_str!("../../../../provide-uterm-ts/testdata/deckmux_names_golden.json");
const TRANSFER: &str =
    include_str!("../../../../provide-uterm-ts/testdata/deckmux_transfer_golden.json");

fn rows<'a>(corpus: &'a Value, section: &str, count: usize) -> &'a [Value] {
    let rows = corpus[section].as_array().unwrap();
    assert_eq!(rows.len(), count, "{section}");
    rows
}

fn text<'a>(row: &'a Value, key: &str) -> &'a str {
    row[key].as_str().unwrap()
}

fn number(row: &Value, key: &str) -> i64 {
    row[key].as_i64().unwrap()
}

#[test]
fn names_and_colors() {
    let corpus: Value = serde_json::from_str(NAMES).unwrap();
    assert_eq!(corpus["adjectives"], json!(ADJECTIVES));
    assert_eq!(corpus["animals"].as_array().unwrap().len(), ANIMALS.len());
    assert_eq!(corpus["animals"], json!(ANIMALS.as_slice()));
    assert_eq!(corpus["colors"], json!(COLORS));
    let none = HashSet::new();
    for row in rows(&corpus, "names", 12) {
        let id = text(row, "connection_id");
        let name = generate_name(id);
        assert_eq!(name, row["name"], "{id}");
        assert_eq!(generate_initials(&name), row["initials"], "{id}");
        assert_eq!(generate_color(id, &none), row["color"], "{id}");
    }
    let walked = text(&rows(&corpus, "names", 12)[0], "connection_id");
    for row in rows(&corpus, "color_walk", 5) {
        let taken = row["taken"].as_array().unwrap().iter();
        let taken: HashSet<_> = taken
            .map(|color| color.as_str().unwrap().to_owned())
            .collect();
        assert_eq!(
            generate_color(walked, &taken),
            row["color"],
            "{}",
            row["name"]
        );
    }
    for row in rows(&corpus, "initials", 14) {
        assert_eq!(
            generate_initials(text(row, "display")),
            row["initials"],
            "{}",
            row["name"]
        );
    }
}

#[test]
fn edges() {
    let corpus: Value = serde_json::from_str(NAMES).unwrap();
    for row in rows(&corpus, "edge", 14) {
        let [top, visible, total] =
            ["scroll_top_line", "visible_lines", "total_lines"].map(|key| number(row, key));
        let (top, height) = viewport_to_edge_range(top, visible, total);
        assert_eq!(
            json!([top, height]),
            json!([row["top_pct"], row["height_pct"]]),
            "{row}"
        );
    }
    for row in rows(&corpus, "positions", 10) {
        let position = line_to_edge_position(number(row, "line"), number(row, "total_lines"));
        assert_eq!(json!(position), row["position"], "{row}");
    }
    for row in rows(&corpus, "centers", 5) {
        let center = scroll_center_line(number(row, "scroll_top"), number(row, "visible_lines"));
        assert_eq!(json!(center), row["center"], "{row}");
    }
}

/// The reference's window, in seconds.
fn manager(mode: QueueMode) -> TransferManager {
    TransferManager::new(30.0, mode).unwrap()
}

fn judged(manager: &TransferManager, idle: f64, waiting: &[&str]) -> Value {
    let waiting: Vec<String> = waiting.iter().map(ToString::to_string).collect();
    let (warn, transfer) = manager.check_auto_transfer(idle, &waiting);
    json!([warn, transfer])
}

#[test]
fn what_is_typed_while_waiting() {
    let corpus: Value = serde_json::from_str(TRANSFER).unwrap();
    for row in rows(&corpus, "queues", 7) {
        let manager = manager(QueueMode::Display);
        let chunks = row["chunks"].as_array().unwrap().iter();
        let displays: Vec<_> = chunks
            .map(|chunk| manager.queue_keystroke("u2", chunk.as_str().unwrap()))
            .collect();
        assert_eq!(json!(displays), row["displays"], "{}", row["name"]);
        let raw: Vec<char> = manager.flush_queue("u2").chars().collect();
        let tail: String = raw[raw.len().saturating_sub(8)..].iter().collect();
        assert_eq!(
            json!([raw.len(), tail]),
            json!([row["raw_length"], row["raw_tail"]])
        );
        assert_eq!(manager.get_queue_display("u2"), row["after_flush"]);
    }
}

#[test]
fn control_changes_hands() {
    let corpus: Value = serde_json::from_str(TRANSFER).unwrap();
    for row in rows(&corpus, "auto", 6) {
        let waiting = row["queued"].as_array().unwrap().iter();
        let waiting: Vec<_> = waiting.map(|user| user.as_str().unwrap()).collect();
        let got = judged(
            &manager(QueueMode::Display),
            row["idle"].as_f64().unwrap(),
            &waiting,
        );
        assert_eq!(
            got,
            json!([row["warn"], row["transfer"]]),
            "{}",
            row["name"]
        );
    }
    let want = &corpus["warning_sequence"];
    assert_eq!(want.as_object().unwrap().len(), 5);
    let once = manager(QueueMode::Display);
    assert_eq!(judged(&once, 25.0, &["u2"]), want["first"]);
    assert_eq!(judged(&once, 26.0, &["u2"]), want["second"]);
    once.reset_warning();
    assert_eq!(judged(&once, 27.0, &["u2"]), want["after_reset"]);
    for (idle, waiting, after) in [
        (25.0, &[][..], "after_empty_queue"),
        (45.0, &["u2"][..], "after_transfer"),
    ] {
        let again = manager(QueueMode::Display);
        judged(&again, 25.0, &["u2"]);
        judged(&again, idle, waiting);
        assert_eq!(judged(&again, 25.0, &["u2"]), want[after], "{after}");
    }

    let want = &corpus["modes"];
    assert_eq!(want.as_object().unwrap().len(), 7);
    let handed = |mode, from: &str, keys: &str, reason| {
        let manager = manager(mode);
        manager.queue_keystroke(from, keys);
        let message = manager.build_transfer_message("u1", "u2", reason);
        (Value::Object(message), manager.get_queue_display(from))
    };
    for (mode, message, after) in [
        (QueueMode::Display, "display", "display_queue_after"),
        (QueueMode::Replay, "replay", "replay_queue_after"),
    ] {
        let got = handed(mode, "u2", "ls\r", TransferReason::Handover);
        assert_eq!(
            (&got.0, got.1.as_str()),
            (&want[message], text(want, after))
        );
    }
    let empty = handed(QueueMode::Display, "u2", "", TransferReason::AutoIdle);
    assert_eq!(empty.0, want["empty"]);
    let other = handed(
        QueueMode::Replay,
        "u3",
        "rm -rf /\r",
        TransferReason::Handover,
    );
    let kept = text(want, "someone_elses_queue_survives");
    assert_eq!(
        (&other.0, other.1.as_str()),
        (&want["someone_elses_queue"], kept)
    );

    let want = &corpus["settings"];
    assert_eq!(want.as_object().unwrap().len(), 9);
    let window = |idle| TransferManager::new(idle, QueueMode::Display).unwrap();
    let got = json!({
        "default_mode": "".parse::<QueueMode>().unwrap().as_str(),
        "default_enabled": manager(QueueMode::Display).auto_transfer_enabled(),
        "zero_disables": window(0.0).auto_transfer_enabled(),
        "negative_disables": window(-1.0).auto_transfer_enabled(),
        "disabled_never_warns": judged(&window(0.0), 1000.0, &["u2"]),
        "short_window_warns_immediately": judged(&window(5.0), 0.0, &["u2"]),
        "short_window_transfers": judged(&window(5.0), 5.0, &["u2"]),
        "max_queue_length": MAX_QUEUE_LENGTH,
        // Rows of `auto` are on both sides of it.
        "warning_lead_s": 10,
    });
    assert_eq!(got, *want);
}
