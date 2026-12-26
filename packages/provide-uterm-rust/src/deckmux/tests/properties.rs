// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

use std::collections::HashSet;

use proptest::prelude::*;
use serde_json::{Map, Value};

use crate::deckmux::*;
use crate::pycompat::{dumps_map, DumpsOptions};

fn scalar() -> impl Strategy<Value = Value> {
    prop_oneof![
        Just(Value::Null),
        any::<bool>().prop_map(Value::from),
        any::<i64>().prop_map(Value::from),
        any::<f64>()
            .prop_filter("finite", |f| f.is_finite())
            .prop_map(Value::from),
        ".{0,16}".prop_map(Value::from),
    ]
}

fn json_value() -> impl Strategy<Value = Value> {
    scalar().prop_recursive(4, 32, 6, |inner| {
        prop_oneof![
            prop::collection::vec(inner.clone(), 0..6).prop_map(Value::Array),
            prop::collection::vec((".{0,8}", inner), 0..6)
                .prop_map(|entries| Value::Object(entries.into_iter().collect())),
        ]
    })
}

fn object() -> impl Strategy<Value = Map<String, Value>> {
    prop::collection::vec((".{0,8}", json_value()), 0..6)
        .prop_map(|entries| entries.into_iter().collect())
}

/// A message built from the keys the service reads.
fn message_like() -> impl Strategy<Value = Map<String, Value>> {
    let keys = prop::sample::select(vec![
        "type",
        "keys",
        "selection",
        "pin",
        "scroll_line",
        "typing",
    ]);
    let values = prop_oneof![
        json_value(),
        prop::sample::select(vec!["presence_update", "queued_input", "control_request"])
            .prop_map(Value::from),
    ];
    prop::collection::vec((keys, values), 0..10).prop_map(|entries| {
        entries
            .into_iter()
            .map(|(k, v)| (k.to_owned(), v))
            .collect()
    })
}

struct Sink;

impl Broadcaster for Sink {
    fn broadcast(&self, _: &str, _: &Message) -> Result<(), DeckMuxError> {
        Ok(())
    }
}

proptest! {
    #[test]
    fn canonical_json_round_trips(map in object()) {
        for style in [DumpsOptions::CANONICAL, DumpsOptions::PYTHON_DEFAULT] {
            let text = dumps_map(&map, &style);
            prop_assert!(text.is_ascii());
            let back: Value = serde_json::from_str(&text).expect("valid JSON");
            prop_assert_eq!(dumps_map(back.as_object().expect("object"), &style), text);
        }
    }

    #[test]
    fn browser_messages_never_panic(messages in prop::collection::vec(message_like(), 0..8)) {
        let service = DeckMuxPresence::new(std::sync::Arc::new(Sink));
        let ws = AnonConn::default();
        service.on_browser_connect("w", &ws, "viewer", None).expect("connect");
        for msg in messages {
            prop_assert_eq!(service.handle_message("w", &ws, &msg, None), Ok(()));
        }
    }

    #[test]
    fn key_display_is_bounded_and_printable(raw in any::<String>()) {
        let shown = encode_keys_display(&raw);
        prop_assert!(shown.chars().count() <= raw.chars().count());
        prop_assert!(shown.chars().all(|c| c >= ' '));
    }

    #[test]
    fn queue_is_bounded_and_chunking_invariant(chunks in prop::collection::vec(".{0,200}", 0..6)) {
        let split = TransferManager::new(30.0, QueueMode::Replay).expect("finite");
        for chunk in &chunks {
            split.queue_keystroke("u", chunk);
        }
        let whole = TransferManager::new(30.0, QueueMode::Replay).expect("finite");
        whole.queue_keystroke("u", &chunks.concat());
        let raw = split.flush_queue("u");
        prop_assert!(raw.chars().count() <= MAX_QUEUE_LENGTH);
        prop_assert_eq!(raw, whole.flush_queue("u"));
    }

    #[test]
    fn rejected_updates_change_nothing(fields in message_like()) {
        let store = PresenceStore::new();
        store.add("u", "n", "#fff", "viewer", "N");
        let before = store.get("u");
        if store.update("u", &fields).is_err() {
            prop_assert_eq!(store.get("u"), before);
        }
    }

    #[test]
    fn derivations_are_total(id in any::<String>(), a in any::<i64>(), b in any::<i64>(), c in any::<i64>()) {
        let color = generate_color(&id, &HashSet::<String>::new());
        prop_assert!(color.starts_with('#'));
        prop_assert!(generate_initials(&generate_name(&id)).chars().count() == 2);
        let _ = (generate_initials(&id), viewport_to_edge_range(a, b, c));
        let _ = (line_to_edge_position(a, b), scroll_center_line(a, b));
    }
}
