// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

use std::collections::HashSet;

use serde_json::{json, Value};

use super::obj;
use crate::deckmux::presence::{now, MAX_PRESENCE_DICT_BYTES, MAX_PRESENCE_DICT_KEYS};
use crate::deckmux::{DeckMuxError, PresenceStore, UserPresence};

fn store_with(users: &[&str]) -> PresenceStore {
    let store = PresenceStore::new();
    for id in users {
        store.add(id, id, "#fff", "admin", "");
    }
    store
}

fn update(store: &PresenceStore, fields: Value) -> Result<Option<UserPresence>, DeckMuxError> {
    store.update("u1", &obj(fields))
}

fn rejection(store: &PresenceStore, fields: Value) -> String {
    update(store, fields).expect_err("rejected").to_string()
}

#[test]
fn defaults_and_to_dict() {
    let p = UserPresence::new("u1", "Alice", "#fff", "admin");
    assert_eq!(p.scroll_line, json!(0));
    assert_eq!(p.queued_keys, "");
    assert!(p.selection.is_none() && p.pin.is_none() && !p.is_owner);
    assert_eq!(p.initials.len(), 0);
    let d = p.to_dict();
    assert_eq!(d["user_id"], "u1");
    assert_eq!(d["is_owner"], false);
    assert_eq!(d["scroll_range"], json!([0, 0]));
    assert_eq!(d["selection"], Value::Null);
    assert_eq!(d["pin"], Value::Null);
    let keys: Vec<&str> = d.keys().map(String::as_str).collect();
    assert_eq!(keys.first(), Some(&"user_id"));
    assert_eq!(keys.last(), Some(&"is_owner"));
}

#[test]
fn to_dict_with_selection_and_pin() {
    let mut p = UserPresence::new("u1", "A", "#000", "viewer");
    p.selection = Some(obj(json!({"start": 1, "end": 5})));
    p.pin = Some(obj(json!({"line": 10})));
    p.scroll_range = json!([2, 8]);
    let d = p.to_dict();
    assert_eq!(d["selection"], json!({"start": 1, "end": 5}));
    assert_eq!(d["pin"], json!({"line": 10}));
    assert_eq!(d["scroll_range"], json!([2, 8]));
}

#[test]
fn idle() {
    let mut p = UserPresence::new("u1", "A", "#000", "viewer");
    assert!(!p.is_idle(30.0));
    p.last_activity_at = now() - 60.0;
    assert!(p.is_idle(30.0));
}

#[test]
fn add_get_count_remove() {
    let store = PresenceStore::new();
    assert_eq!(store.count(), 0);
    assert_eq!(store.get_all().len(), 0);
    let p = store.add("u1", "Alice", "#fff", "admin", "AL");
    assert_eq!((p.user_id.as_str(), p.initials.as_str()), ("u1", "AL"));
    assert_eq!(store.get("u1"), Some(p));
    assert_eq!(store.count(), 1);
    assert_eq!(store.get("nope"), None);
    assert_eq!(store.remove("u1").map(|p| p.user_id).as_deref(), Some("u1"));
    assert_eq!(store.get("u1"), None);
    assert_eq!(store.remove("nope"), None);
}

#[test]
fn update_fields() {
    let store = store_with(&["u1"]);
    let before = now();
    let u = update(&store, json!({"typing": true, "scroll_line": 42}))
        .expect("ok")
        .expect("present");
    assert_eq!(u.typing, json!(true));
    assert_eq!(u.scroll_line, json!(42));
    assert!(u.last_activity_at >= before);
    assert_eq!(
        store.update("nope", &obj(json!({"typing": true}))),
        Ok(None)
    );
    assert!(rejection(&store, json!({"nonexistent_field": "v"})).contains("nonexistent_field"));
}

#[test]
fn update_every_field() {
    let store = store_with(&["u1"]);
    let u = update(
        &store,
        json!({
            "scroll_line": 1, "total_lines": 2, "cols": 3, "rows": 4, "scroll_range": [1, 2],
            "selection": {"a": 1}, "pin": {"b": 2}, "typing": true, "queued_keys": "q",
            "is_owner": true, "initials": "AL", "name": "New", "color": "#000", "role": "op",
            "user_id": "u1", "last_activity_at": 5.0,
        }),
    )
    .expect("ok")
    .expect("present");
    assert_eq!(
        (&u.scroll_line, &u.total_lines, &u.cols, &u.rows),
        (&json!(1), &json!(2), &json!(3), &json!(4))
    );
    assert_eq!(u.queued_keys, "q");
    assert!(u.is_owner);
    assert_eq!(
        (u.initials, u.name, u.color, u.role),
        ("AL".into(), "New".into(), "#000".into(), "op".into())
    );
}

#[test]
fn browser_values_are_stored_verbatim() {
    let store = store_with(&["u1"]);
    let fields: Value =
        serde_json::from_str(r#"{"scroll_line":1.0,"cols":"wide","total_lines":1e3}"#)
            .expect("json");
    update(&store, fields).expect("ok");
    let text = serde_json::to_string(&store.get("u1").expect("u1").to_dict()).expect("json");
    assert!(text.contains(r#""scroll_line":1.0"#), "{text}");
    assert!(text.contains(r#""cols":"wide""#), "{text}");
}

#[test]
fn selection_and_pin() {
    let store = store_with(&["u1"]);
    let sel = json!({"start": {"row": 1, "col": 2}, "end": {"row": 3, "col": 4}});
    let u = update(&store, json!({"selection": sel, "pin": {"line": 10}}))
        .expect("ok")
        .expect("present");
    assert_eq!(u.selection, sel.as_object().cloned());
    let u = update(&store, json!({"selection": null, "pin": null}))
        .expect("ok")
        .expect("present");
    assert!(u.selection.is_none() && u.pin.is_none());
}

#[test]
fn selection_rejected() {
    let store = store_with(&["u1"]);
    let big = json!({"blob": "x".repeat(4096)});
    let msg = rejection(&store, json!({"scroll_line": 9, "selection": big}));
    assert!(msg.contains("invalid presence selection"), "{msg}");
    let stored = store.get("u1").expect("u1");
    assert!(stored.selection.is_none());
    assert_eq!(stored.scroll_line, json!(0));
    assert!(rejection(&store, json!({ "pin": big })).contains("invalid presence pin"));

    let many: serde_json::Map<String, Value> = (0..=MAX_PRESENCE_DICT_KEYS)
        .map(|i| ("k".repeat(i + 1), json!(i)))
        .collect();
    assert!(rejection(&store, json!({ "selection": many })).contains("too many keys"));
    assert!(rejection(&store, json!({"selection": "x"})).contains("must be a dict"));
    assert!(rejection(&store, json!({"pin": [1, 2]})).contains("invalid presence pin"));
}

#[test]
fn selection_limits_are_inclusive() {
    let store = store_with(&["u1"]);
    let exactly: serde_json::Map<String, Value> = (0..MAX_PRESENCE_DICT_KEYS)
        .map(|i| ("k".repeat(i + 1), json!(i)))
        .collect();
    assert!(update(&store, json!({ "selection": exactly })).is_ok());
    // Python measures `len(json.dumps(v))`: `{"b": "..."}` is 9 bytes of
    // overhead with the default separators.
    let fits = "x".repeat(MAX_PRESENCE_DICT_BYTES - 9);
    assert!(update(&store, json!({"selection": {"b": fits}})).is_ok());
    let over = "x".repeat(MAX_PRESENCE_DICT_BYTES - 8);
    assert!(rejection(&store, json!({"selection": {"b": over}})).contains("too large"));
}

#[test]
fn insertion_order_and_replacement() {
    let store = store_with(&["u1", "u2"]);
    store.add("u1", "Alice2", "#111", "admin", "");
    let all = store.get_all();
    assert_eq!(all.len(), 2);
    assert_eq!(all[0].name, "Alice2");
    assert_eq!(all[1].user_id, "u2");
}

#[test]
fn ownership() {
    let store = store_with(&["u1", "u2"]);
    assert_eq!(store.get_owner(), None);
    store.set_owner("u1");
    assert_eq!(store.get_owner().map(|p| p.user_id).as_deref(), Some("u1"));
    assert!(!store.get("u2").expect("u2").is_owner);
    store.set_owner("u2");
    assert!(!store.get("u1").expect("u1").is_owner);
    assert!(store.get("u2").expect("u2").is_owner);
    store.clear_owner();
    assert_eq!(store.get_owner(), None);
}

#[test]
fn sync_payload_and_taken_colors() {
    let store = PresenceStore::new();
    assert!(store.taken_colors().is_empty());
    let empty = store.get_sync_payload(obj(json!({})));
    assert_eq!(empty["users"], json!([]));
    store.add("u1", "Alice", "#e74c3c", "admin", "");
    store.add("u2", "Bob", "#3498db", "viewer", "");
    let payload = store.get_sync_payload(obj(json!({"idle_timeout": 30})));
    assert_eq!(payload["type"], "presence_sync");
    assert_eq!(payload["users"][0]["user_id"], "u1");
    let want: HashSet<String> = ["#e74c3c", "#3498db"].map(String::from).into();
    assert_eq!(store.taken_colors(), want);
}

#[test]
fn prune_idle() {
    let store = store_with(&["u1", "u2", "u3"]);
    assert_eq!(store.prune_idle(60.0).len(), 0);
    store.backdate("u3", 120.0);
    assert_eq!(store.prune_idle(60.0), vec!["u3".to_owned()]);
    let ids: Vec<String> = store.get_all().into_iter().map(|p| p.user_id).collect();
    assert_eq!(ids, ["u1", "u2"]);
}

#[test]
fn concurrent_store() {
    let store = store_with(&["u0", "u1", "u2", "u3"]);
    std::thread::scope(|scope| {
        for _ in 0..8 {
            scope.spawn(|| {
                for i in 0..200 {
                    let id = format!("u{}", i % 4);
                    let fields = obj(json!({"scroll_line": i, "typing": i % 2 == 0}));
                    store.update(&id, &fields).expect("ok");
                    store.set_owner(&id);
                    let _ = store.get_owner();
                    let _ = store.get_sync_payload(obj(json!({"k": 1})));
                    let _ = store.taken_colors();
                }
            });
        }
    });
    assert_eq!(store.count(), 4);
}

#[test]
fn oversized_verbatim_values_are_rejected() {
    let store = store_with(&["u1"]);
    let big = "x".repeat(MAX_PRESENCE_DICT_BYTES);
    for field in [
        "scroll_line",
        "scroll_range",
        "total_lines",
        "typing",
        "cols",
        "rows",
    ] {
        assert!(
            rejection(&store, json!({ field: big })).contains("too large"),
            "{field}"
        );
    }
    assert_eq!(store.get("u1").expect("u1").cols, json!(0));
}

#[test]
fn debug_hides_queued_keys() {
    let store = store_with(&["u1"]);
    let user = update(&store, json!({"queued_keys": "hunter2"})).expect("ok");
    assert!(!format!("{user:?} {store:?}").contains("hunter2"));
}

#[test]
fn debug_shows_who_it_is() {
    let printed = format!("{:?}", UserPresence::new("u1", "Alice", "#fff", "admin"));
    assert!(printed.starts_with("UserPresence { user_id: \"u1\", name: \"Alice\", role: \"admin\""));
}

#[test]
fn the_clock_is_the_wall_clock() {
    let time = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .expect("after 1970");
    assert!((now() - time.as_secs_f64()).abs() < 60.0);
}

/// Longer than the threshold, not as long as it.
#[test]
fn nobody_is_idle_past_an_endless_threshold() {
    let mut p = UserPresence::new("u1", "A", "#000", "viewer");
    p.last_activity_at = f64::NEG_INFINITY;
    assert!(p.is_idle(f64::MAX));
    assert!(!p.is_idle(f64::INFINITY));
}

/// The entry stays under the id it was added with; the field is what is sent.
#[test]
fn the_published_id_can_be_replaced() {
    let store = store_with(&["u1"]);
    let user = update(&store, json!({"user_id": "other"})).expect("ok");
    assert_eq!(user.expect("present").to_dict()["user_id"], "other");
    assert!(store.get("u1").is_some() && store.get("other").is_none());
}

/// `1e400` is valid JSON, reads as an infinity, and could not be sent on.
#[test]
fn infinite_numbers_are_rejected_wherever_they_are() {
    let store = store_with(&["u1"]);
    for fields in [
        r#"{"cols": 1e400}"#,
        r#"{"scroll_range": [0, -1e400]}"#,
        r#"{"selection": {"start": {"row": [1e400]}}}"#,
        r#"{"pin": {"line": 1e400}}"#,
    ] {
        let fields = serde_json::from_str(fields).expect("json");
        assert!(rejection(&store, fields).contains("not a JSON number"));
    }
    let before = store.get("u1").expect("u1");
    assert_eq!((before.cols, before.pin), (json!(0), None));
}
