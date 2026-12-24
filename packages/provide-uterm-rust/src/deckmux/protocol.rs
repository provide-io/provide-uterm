// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Message constants and wire builders (Python `_protocol.py`).

use serde_json::{Map, Value};

use super::DeckMuxError;

/// A `DeckMux` wire message: an ordered JSON object.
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

/// Why input control changed hands.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TransferReason {
    /// Handed over.
    Handover,
    /// The owner was idle.
    AutoIdle,
    /// An admin took control.
    AdminTakeover,
    /// The lease expired.
    LeaseExpired,
}

impl TransferReason {
    /// The wire string.
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Handover => "handover",
            Self::AutoIdle => "auto_idle",
            Self::AdminTakeover => "admin_takeover",
            Self::LeaseExpired => "lease_expired",
        }
    }
}

/// What happens to a non-owner's queued keys on transfer.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum QueueMode {
    /// Show queued keys without replaying them.
    #[default]
    Display,
    /// Replay queued keys on transfer.
    Replay,
}

impl QueueMode {
    /// The wire string.
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Display => "display",
            Self::Replay => "replay",
        }
    }
}

impl std::str::FromStr for QueueMode {
    type Err = DeckMuxError;

    /// `display`, `replay`, or empty for the default.
    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s {
            "" | "display" => Ok(Self::Display),
            "replay" => Ok(Self::Replay),
            other => Err(DeckMuxError::UnknownQueueMode(other.to_owned())),
        }
    }
}

/// Display glyph for a raw keystroke sequence.
fn key_symbol(keys: &[char]) -> Option<char> {
    Some(match keys {
        ['\x1b', '[', 'A'] => '↑',
        ['\x1b', '[', 'B'] => '↓',
        ['\x1b', '[', 'C'] => '→',
        ['\x1b', '[', 'D'] => '←',
        ['\r' | '\n'] => '↵',
        ['\t'] => '⇥',
        ['\x7f' | '\x08'] => '⌫',
        ['\x1b'] => '⎋',
        _ => return None,
    })
}

/// Convert raw keystrokes to display symbols: known sequences become glyphs,
/// printable characters pass through and other controls are dropped.
#[must_use]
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
#[must_use]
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
#[must_use]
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
#[must_use]
pub fn make_presence_leave(user_id: &str) -> Message {
    object([
        ("type", MSG_PRESENCE_LEAVE.into()),
        ("user_id", user_id.into()),
    ])
}

/// Build a `control_transfer`.
#[must_use]
pub fn make_control_transfer(
    from_user: &str,
    to_user: &str,
    reason: TransferReason,
    queued_keys: &str,
) -> Message {
    object([
        ("type", MSG_CONTROL_TRANSFER.into()),
        ("from_user_id", from_user.into()),
        ("to_user_id", to_user.into()),
        ("reason", reason.as_str().into()),
        ("queued_keys", queued_keys.into()),
    ])
}
