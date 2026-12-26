// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! The shared corpora of names, edges and of control that changes hands.

use std::collections::HashSet;

use serde_json::{json, Map, Value};

use crate::deckmux::names::{ADJECTIVES, ANIMALS, COLORS};
use crate::deckmux::presence::{MAX_PRESENCE_DICT_BYTES, MAX_PRESENCE_DICT_KEYS};
use crate::deckmux::*;

const PRESENCE: &str = include_str!("../../../../provide-uterm-ts/testdata/deckmux_golden.json");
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

fn fields(value: Value) -> Map<String, Value> {
    match value {
        Value::Object(fields) => fields,
        other => panic!("not an object: {other}"),
    }
}

fn somebody() -> PresenceStore {
    let store = PresenceStore::new();
    store.add("u1", "Alice", "#ff0000", "operator", "AL");
    store
}

#[test]
fn what_a_browser_says_of_itself() {
    let corpus: Value = serde_json::from_str(PRESENCE).unwrap();
    for row in rows(&corpus, "keys", 16) {
        let shown = encode_keys_display(text(row, "raw"));
        assert_eq!(shown, text(row, "display"), "{}", row["name"]);
    }
    let symbols = corpus["key_symbols"].as_object().unwrap();
    assert_eq!(symbols.len(), 10);
    for (keys, symbol) in symbols {
        assert_eq!(json!(encode_keys_display(keys)), *symbol, "{keys:?}");
    }
    let mut judged = 0;
    for row in rows(&corpus, "validation", 16) {
        // An object of Python's, which no JSON holds.
        if row["value"] == "<unserialisable>" {
            continue;
        }
        let (store, field) = (somebody(), text(row, "field"));
        let refused = store.update("u1", &fields(json!({field: row["value"]})));
        let refused = refused.err().map(|error| error.to_string());
        assert_eq!(json!(refused), row["error"], "{}", row["name"]);
        let kept = &store.get("u1").unwrap().to_dict()[field];
        let unchanged = kept.is_null();
        assert_eq!(unchanged, row["stored_is_unchanged"], "{}", row["name"]);
        judged += 1;
    }
    assert_eq!(judged, 15);

    let want = &corpus["partial_update"];
    let store = somebody();
    let both = json!({"scroll_line": 42, "pin": {"a": "x".repeat(4000)}});
    let refused = store.update("u1", &fields(both)).unwrap_err();
    let kept = store.get("u1").unwrap();
    let got = json!({
        "error": refused.to_string(),
        "scroll_line_after": kept.scroll_line,
        "pin_after": kept.pin,
    });
    assert_eq!(got, *want);
    let limits = [MAX_PRESENCE_DICT_BYTES, MAX_PRESENCE_DICT_KEYS];
    let want = json!([corpus["max_dict_bytes"], corpus["max_dict_keys"]]);
    assert_eq!(json!(limits), want);
}

#[test]
fn who_is_there() {
    let corpus: Value = serde_json::from_str(PRESENCE).unwrap();
    let id = |user: Option<UserPresence>| user.map(|user| user.user_id);
    let store = somebody();
    store.add("u2", "Bob", "#00ff00", "viewer", "");
    let count = store.count();
    let mut colors: Vec<_> = store.taken_colors().into_iter().collect();
    colors.sort();
    store.set_owner("u1");
    let first = id(store.get_owner());
    store.set_owner("u2");
    let second = id(store.get_owner());
    let owners = store.get_all().into_iter().filter(|user| user.is_owner);
    let owners: Vec<_> = owners.map(|user| user.user_id).collect();
    store.clear_owner();
    let unknown = store.update("u1", &fields(json!({"nonsense": 1})));
    let absent = store.update("nobody", &fields(json!({"typing": true})));
    let got = json!({
        "count": count,
        "colors": colors,
        "first_owner": first,
        "second_owner": second,
        "owners_after_set": owners,
        "owner_after_clear": id(store.get_owner()),
        "unknown_field": unknown.unwrap_err().to_string(),
        "update_a_user_that_is_not_there": id(absent.unwrap()),
        "remove_returns_the_user": id(store.remove("u2")),
        "remove_a_user_that_is_not_there": id(store.remove("nobody")),
        "count_after_remove": store.count(),
        "get_a_user_that_is_not_there": id(store.get("nobody")),
    });
    assert_eq!(got, corpus["store"]);

    let store = PresenceStore::new();
    // The clock runs on between here and the question, so whoever is exactly
    // at the threshold is a little before it.
    let ages = [("fresh", 0.0), ("stale", 100.0), ("exact", 59.0)];
    for (user, age) in ages {
        store.add(user, "A", "#f00", "viewer", "");
        store.backdate(user, age);
    }
    let idle = |user| store.get(user).unwrap().is_idle(60.0);
    let idle = json!({
        "fresh": idle("fresh"),
        "stale": idle("stale"),
        "exactly_at_the_threshold": idle("exact"),
    });
    let pruned = store.prune_idle(60.0);
    let mut remaining: Vec<_> = store.get_all().into_iter().map(|u| u.user_id).collect();
    remaining.sort();
    let got = json!({"idle_states": idle, "pruned": pruned, "remaining": remaining});
    assert_eq!(got, corpus["idle"]);
}

#[test]
fn what_is_told_of_who_is_there() {
    let corpus: Value = serde_json::from_str(PRESENCE).unwrap();
    let default = UserPresence::new("u", "n", "c", "r").to_dict();
    assert_eq!(Value::Object(default), corpus["default_user"]);
    let update =
        |given: Value| make_presence_update("u1", "Alice", "#ff0000", "operator", &fields(given));
    let config = json!({"idle_threshold_s": 60});
    let full = json!({
        "scroll_line": 10,
        "scroll_range": [0, 24],
        "total_lines": 100,
        "selection": {"start": 1},
        "pin": {"row": 2},
        "typing": true,
        "queued_keys": "ls",
        "is_owner": true,
    });
    let got = json!({
        "types": {
            "presence_update": MSG_PRESENCE_UPDATE,
            "presence_sync": MSG_PRESENCE_SYNC,
            "presence_leave": MSG_PRESENCE_LEAVE,
            "control_transfer": MSG_CONTROL_TRANSFER,
            "queued_input": MSG_QUEUED_INPUT,
            "control_request": MSG_CONTROL_REQUEST,
            "auto_transfer_warning": MSG_AUTO_TRANSFER_WARNING,
        },
        "bare_update": update(json!({})),
        "full_update": update(full),
        "update_ignores_unknown_fields": update(json!({"nonsense": 1, "cols": 80})),
        "leave": make_presence_leave("u1"),
        "transfer": make_control_transfer("u1", "u2", TransferReason::Handover, "ls"),
        "transfer_without_queue": make_control_transfer("u1", "u2", TransferReason::AutoIdle, ""),
        "sync": somebody().get_sync_payload(fields(config)),
        "empty_sync": make_presence_sync(Vec::new(), Map::new()),
    });
    assert_eq!(got, corpus["messages"]);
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
