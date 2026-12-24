// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Names, edge math and wire builders.

use std::collections::HashSet;

use serde_json::json;

use super::obj;
use crate::deckmux::edge::round4;
use crate::deckmux::names::{digest, modulo, title_word, ADJECTIVES, ANIMALS, COLORS};
use crate::deckmux::*;

#[test]
fn hash_modulo_is_big_endian() {
    assert_eq!(digest("test"), digest("test"));
    assert_ne!(digest("a"), digest("b"));
    assert_eq!(modulo(&[1, 0], 7), 256 % 7);
}

#[test]
fn colors() {
    let none = HashSet::new();
    assert_eq!(
        generate_color("conn-1", &none),
        generate_color("conn-1", &none)
    );
    let base = modulo(&digest("forward-test"), COLORS.len());
    assert_eq!(generate_color("forward-test", &none), COLORS[base]);
    let taken: HashSet<String> = [COLORS[base].to_owned()].into();
    assert_eq!(
        generate_color("forward-test", &taken),
        COLORS[(base + 1) % COLORS.len()]
    );
    let all: HashSet<String> = COLORS.map(String::from).into();
    assert_eq!(generate_color("forward-test", &all), COLORS[base]);
}

#[test]
fn names_and_initials() {
    let name = generate_name("some-connection");
    let (adjective, animal) = name.split_once(' ').expect("two words");
    assert!(ADJECTIVES.contains(&adjective.to_lowercase().as_str()));
    assert!(ANIMALS.contains(&animal.to_lowercase().as_str()));
    for (input, want) in [
        ("Red Fox", "RF"),
        ("red fox", "RF"),
        ("Alice", "AL"),
        ("A B C", "AB"),
        ("A", "A"),
        ("héllo", "HÉ"),
        ("", ""),
        // Python `"ß".upper()` is "SS".
        ("ß x", "SSX"),
    ] {
        assert_eq!(generate_initials(input), want, "{input}");
    }
    assert_eq!(title_word(""), "");
    assert_eq!(title_word("red"), "Red");
}

// Exact values are the contract: both sides round the same binary value.
#[allow(clippy::float_cmp)]
#[test]
fn edge_ranges() {
    for (top, visible, total, want) in [
        (0, 24, 100, (0.0, 0.24)),
        (50, 24, 100, (0.5, 0.24)),
        (76, 24, 100, (0.76, 0.24)),
        (90, 24, 100, (0.9, 0.1)),
        (0, 24, 0, (0.0, 1.0)),
        (0, 24, -5, (0.0, 1.0)),
        (0, 100, 100, (0.0, 1.0)),
        (0, 200, 100, (0.0, 1.0)),
        (1, 24, 1, (1.0, 0.0)),
    ] {
        assert_eq!(viewport_to_edge_range(top, visible, total), want);
    }
    assert_eq!(viewport_to_edge_range(1, 24, 3).0, 0.3333);
    assert_eq!(viewport_to_edge_range(0, 1, 3).1, 0.3333);
    for (line, total, want) in [
        (0, 100, 0.0),
        (50, 100, 0.5),
        (100, 100, 1.0),
        (150, 100, 1.0),
        (0, 0, 0.0),
        (10, -5, 0.0),
        (1, 1, 1.0),
        (1, 3, 0.3333),
    ] {
        assert_eq!(line_to_edge_position(line, total), want);
    }
    assert_eq!(round4(2.0 / 3.0), 0.6667);
    // Python `round(1 / 32, 4)`: an exact tie goes to even.
    assert_eq!(line_to_edge_position(1, 32), 0.0312);
    for (top, visible, want) in [(0, 24, 12), (50, 24, 62), (10, 25, 22), (0, -3, -2)] {
        assert_eq!(scroll_center_line(top, visible), want);
    }
}

#[test]
fn message_constants() {
    assert_eq!(MSG_PRESENCE_UPDATE, "presence_update");
    assert_eq!(MSG_PRESENCE_SYNC, "presence_sync");
    assert_eq!(MSG_PRESENCE_LEAVE, "presence_leave");
    assert_eq!(MSG_CONTROL_TRANSFER, "control_transfer");
    assert_eq!(MSG_QUEUED_INPUT, "queued_input");
    assert_eq!(MSG_CONTROL_REQUEST, "control_request");
    assert_eq!(MSG_AUTO_TRANSFER_WARNING, "auto_transfer_warning");
    for (reason, want) in [
        (TransferReason::Handover, "handover"),
        (TransferReason::AutoIdle, "auto_idle"),
        (TransferReason::AdminTakeover, "admin_takeover"),
        (TransferReason::LeaseExpired, "lease_expired"),
    ] {
        assert_eq!(reason.as_str(), want);
    }
    for (text, want) in [
        ("", "display"),
        ("display", "display"),
        ("replay", "replay"),
    ] {
        assert_eq!(text.parse::<QueueMode>().expect("mode").as_str(), want);
    }
    assert!("bogus".parse::<QueueMode>().is_err());
}

#[test]
fn key_display() {
    for (raw, want) in [
        ("\x1b[A", "↑"),
        ("\r", "↵"),
        ("\t", "⇥"),
        ("hello", "hello"),
        ("ls\r", "ls↵"),
        ("\x1b[Ahello\x1b[D", "↑hello←"),
        ("\x01", ""),
        ("a\x02b", "ab"),
        ("", ""),
        ("\x1b[", "⎋["),
    ] {
        assert_eq!(encode_keys_display(raw), want, "{raw:?}");
    }
}

#[test]
fn builders() {
    let msg = make_presence_update("u1", "Alice", "#fff", "admin", &obj(json!({})));
    assert_eq!(msg.len(), 5);
    let fields = obj(json!({
        "typing": true, "scroll_line": 42, "is_owner": true, "unknown_field": "ignored",
    }));
    let msg = make_presence_update("u1", "Alice", "#fff", "admin", &fields);
    // Python's key order, independent of the caller's.
    let keys: Vec<&str> = msg.keys().map(String::as_str).collect();
    assert_eq!(
        keys,
        [
            "type",
            "user_id",
            "name",
            "color",
            "role",
            "scroll_line",
            "typing",
            "is_owner"
        ]
    );
    let leave = make_presence_leave("u1");
    assert_eq!(leave.len(), 2);
    assert_eq!(leave["user_id"], "u1");
}
