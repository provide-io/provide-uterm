// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Message constants and wire builders (Python `_protocol.py`).

use serde_json::{Map, Value};

/// A DeckMux wire message: an ordered JSON object.
pub type Message = Map<String, Value>;

/// One user's presence changed.
pub const MSG_PRESENCE_UPDATE: &str = "presence_update";
/// The full roster, sent to a joining browser.
pub const MSG_PRESENCE_SYNC: &str = "presence_sync";
/// A user disconnected.
pub const MSG_PRESENCE_LEAVE: &str = "presence_leave";
/// The input owner changed.
pub const MSG_CONTROL_TRANSFER: &str = "control_transfer";
/// A non-owner typed.
pub const MSG_QUEUED_INPUT: &str = "queued_input";
/// A browser asked for, or gave up, control.
pub const MSG_CONTROL_REQUEST: &str = "control_request";
/// The owner is about to lose control for being idle.
pub const MSG_AUTO_TRANSFER_WARNING: &str = "auto_transfer_warning";

/// Transfer reason: handed over.
pub const REASON_HANDOVER: &str = "handover";
/// Transfer reason: the owner was idle.
pub const REASON_AUTO_IDLE: &str = "auto_idle";
/// Transfer reason: an admin took control.
pub const REASON_ADMIN_TAKEOVER: &str = "admin_takeover";
/// Transfer reason: the lease expired.
pub const REASON_LEASE_EXPIRED: &str = "lease_expired";

/// Queue mode: show queued keys without replaying them.
pub const QUEUE_MODE_DISPLAY: &str = "display";
/// Queue mode: replay queued keys on transfer.
pub const QUEUE_MODE_REPLAY: &str = "replay";

/// Display glyph for a raw keystroke sequence.
fn key_symbol(keys: &[char]) -> Option<char> {
    Some(match keys {
        ['\x1b', '[', 'A'] => '↑',
        ['\x1b', '[', 'B'] => '↓',
        ['\x1b', '[', 'C'] => '→',
        ['\x1b', '[', 'D'] => '←',
        ['\r'] | ['\n'] => '↵',
        ['\t'] => '⇥',
        ['\x7f'] | ['\x08'] => '⌫',
        ['\x1b'] => '⎋',
        _ => return None,
    })
}

/// Convert raw keystrokes to display symbols: known sequences become glyphs,
/// printable characters pass through and other controls are dropped.
pub fn encode_keys_display(raw_keys: &str) -> String {
    let chars: Vec<char> = raw_keys.chars().collect();
    let mut out = String::new();
    let mut i = 0;
    while i < chars.len() {
        if let Some(symbol) = chars.get(i..i + 3).and_then(key_symbol) {
            out.push(symbol);
            i += 3;
            continue;
        }
        if let Some(symbol) = key_symbol(&chars[i..=i]) {
            out.push(symbol);
        } else if chars[i] >= ' ' {
            out.push(chars[i]);
        }
        i += 1;
    }
    out
}

/// Build an ordered object from string keys and values.
pub(super) fn object<const N: usize>(entries: [(&str, Value); N]) -> Message {
    entries
        .into_iter()
        .map(|(k, v)| (k.to_owned(), v))
        .collect()
}

/// Optional keys [`make_presence_update`] copies through, in wire order.
const PRESENCE_UPDATE_OPTIONAL: [&str; 8] = [
    "scroll_line",
    "scroll_range",
    "total_lines",
    "selection",
    "pin",
    "typing",
    "queued_keys",
    "is_owner",
];

/// Build a `presence_update`, copying only the allow-listed optional fields.
pub fn make_presence_update(
    user_id: &str,
    name: &str,
    color: &str,
    role: &str,
    fields: &Map<String, Value>,
) -> Message {
    let mut msg = object([
        ("type", MSG_PRESENCE_UPDATE.into()),
        ("user_id", user_id.into()),
        ("name", name.into()),
        ("color", color.into()),
        ("role", role.into()),
    ]);
    for key in PRESENCE_UPDATE_OPTIONAL {
        if let Some(value) = fields.get(key) {
            msg.insert(key.to_owned(), value.clone());
        }
    }
    msg
}

/// Build a `presence_sync`.
pub fn make_presence_sync(users: Vec<Message>, config: Message) -> Message {
    object([
        ("type", MSG_PRESENCE_SYNC.into()),
        (
            "users",
            Value::Array(users.into_iter().map(Value::Object).collect()),
        ),
        ("config", Value::Object(config)),
    ])
}

/// Build a `presence_leave`.
pub fn make_presence_leave(user_id: &str) -> Message {
    object([
        ("type", MSG_PRESENCE_LEAVE.into()),
        ("user_id", user_id.into()),
    ])
}

/// Build a `control_transfer`.
pub fn make_control_transfer(
    from_user: &str,
    to_user: &str,
    reason: &str,
    queued_keys: &str,
) -> Message {
    object([
        ("type", MSG_CONTROL_TRANSFER.into()),
        ("from_user_id", from_user.into()),
        ("to_user_id", to_user.into()),
        ("reason", reason.into()),
        ("queued_keys", queued_keys.into()),
    ])
}
