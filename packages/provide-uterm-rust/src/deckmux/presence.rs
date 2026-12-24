// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Per-session presence state (Python `_presence.py`).

use std::collections::HashSet;
use std::sync::Mutex;
use std::time::{SystemTime, UNIX_EPOCH};

use serde_json::{Map, Value};

use super::canonical::{dumps_object, DEFAULT};
use super::protocol::{make_presence_sync, object, Message};
use super::{lock, DeckMuxError};

// Caps for the untrusted `selection` / `pin` objects a browser ships: they are
// stored and re-broadcast, so an unbounded value amplifies memory.
pub(super) const MAX_PRESENCE_DICT_BYTES: usize = 2048;
pub(super) const MAX_PRESENCE_DICT_KEYS: usize = 16;

/// Wall-clock time in Unix seconds.
pub(super) fn now() -> f64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0.0, |d| d.as_secs_f64())
}

/// Ephemeral presence state for one user in a session.
///
/// The viewport and typing fields hold the browser's JSON values verbatim, as
/// Python does, so that they are re-broadcast unchanged.
#[derive(Clone, Debug, PartialEq)]
pub struct UserPresence {
    /// Stable user id.
    pub user_id: String,
    /// Display name.
    pub name: String,
    /// Display color hex.
    pub color: String,
    /// Session role.
    pub role: String,
    /// Two-character initials.
    pub initials: String,
    /// First visible line.
    pub scroll_line: Value,
    /// Visible line range; `[0, 0]` by default.
    pub scroll_range: Value,
    /// Lines in the scrollback.
    pub total_lines: Value,
    /// Current selection.
    pub selection: Option<Map<String, Value>>,
    /// Pinned position.
    pub pin: Option<Map<String, Value>>,
    /// Whether the user is typing.
    pub typing: Value,
    /// Display form of the queued keystrokes.
    pub queued_keys: String,
    /// Viewport columns.
    pub cols: Value,
    /// Viewport rows.
    pub rows: Value,
    /// Unix seconds of the last update.
    pub last_activity_at: f64,
    /// Whether the user holds input control.
    pub is_owner: bool,
}

impl UserPresence {
    /// A presence with default viewport state, active now.
    pub fn new(user_id: &str, name: &str, color: &str, role: &str) -> Self {
        Self {
            user_id: user_id.to_owned(),
            name: name.to_owned(),
            color: color.to_owned(),
            role: role.to_owned(),
            initials: String::new(),
            scroll_line: 0.into(),
            scroll_range: Value::Array(vec![0.into(), 0.into()]),
            total_lines: 0.into(),
            selection: None,
            pin: None,
            typing: false.into(),
            queued_keys: String::new(),
            cols: 0.into(),
            rows: 0.into(),
            last_activity_at: now(),
            is_owner: false,
        }
    }

    /// Whether the user has been idle longer than `threshold_s`.
    pub fn is_idle(&self, threshold_s: f64) -> bool {
        now() - self.last_activity_at > threshold_s
    }

    /// The wire object for JSON transport.
    pub fn to_dict(&self) -> Message {
        let dict = |v: &Option<Map<String, Value>>| v.clone().map_or(Value::Null, Value::Object);
        object([
            ("user_id", self.user_id.as_str().into()),
            ("name", self.name.as_str().into()),
            ("color", self.color.as_str().into()),
            ("role", self.role.as_str().into()),
            ("initials", self.initials.as_str().into()),
            ("scroll_line", self.scroll_line.clone()),
            ("scroll_range", self.scroll_range.clone()),
            ("total_lines", self.total_lines.clone()),
            ("selection", dict(&self.selection)),
            ("pin", dict(&self.pin)),
            ("typing", self.typing.clone()),
            ("queued_keys", self.queued_keys.as_str().into()),
            ("cols", self.cols.clone()),
            ("rows", self.rows.clone()),
            ("is_owner", self.is_owner.into()),
        ])
    }

    /// Set one already-validated field.
    fn set(&mut self, key: &str, value: &Value) {
        let text = || value.as_str().unwrap_or_default().to_owned();
        match key {
            "scroll_line" => self.scroll_line = value.clone(),
            "scroll_range" => self.scroll_range = value.clone(),
            "total_lines" => self.total_lines = value.clone(),
            "cols" => self.cols = value.clone(),
            "rows" => self.rows = value.clone(),
            "typing" => self.typing = value.clone(),
            "selection" => self.selection = value.as_object().cloned(),
            "pin" => self.pin = value.as_object().cloned(),
            "queued_keys" => self.queued_keys = text(),
            "initials" => self.initials = text(),
            "name" => self.name = text(),
            "color" => self.color = text(),
            "role" => self.role = text(),
            "user_id" => self.user_id = text(),
            "is_owner" => self.is_owner = value.as_bool().unwrap_or_default(),
            "last_activity_at" => self.last_activity_at = value.as_f64().unwrap_or_default(),
            _ => {}
        }
    }
}

/// Whether `key` names a settable [`UserPresence`] field.
fn is_known_field(key: &str) -> bool {
    matches!(
        key,
        "scroll_line"
            | "scroll_range"
            | "total_lines"
            | "selection"
            | "pin"
            | "typing"
            | "queued_keys"
            | "cols"
            | "rows"
            | "is_owner"
            | "initials"
            | "name"
            | "color"
            | "role"
            | "user_id"
            | "last_activity_at"
    )
}

/// Check an untrusted `selection`/`pin` value; null clears the field.
fn validate_presence_dict(field: &str, value: &Value) -> Result<(), DeckMuxError> {
    let reject = |reason: String| {
        Err(DeckMuxError::InvalidPresence {
            field: field.to_owned(),
            reason,
        })
    };
    let map = match value {
        Value::Null => return Ok(()),
        Value::Object(map) => map,
        _ => return reject("must be a dict or None".to_owned()),
    };
    if map.len() > MAX_PRESENCE_DICT_KEYS {
        return reject(format!(
            "too many keys ({} > {MAX_PRESENCE_DICT_KEYS})",
            map.len()
        ));
    }
    let size = dumps_object(map, DEFAULT).len();
    if size > MAX_PRESENCE_DICT_BYTES {
        return reject(format!(
            "too large ({size} > {MAX_PRESENCE_DICT_BYTES} bytes)"
        ));
    }
    Ok(())
}

/// Per-session presence registry, iterated in insertion order.
#[derive(Debug, Default)]
pub struct PresenceStore {
    users: Mutex<Vec<(String, UserPresence)>>,
}

impl PresenceStore {
    /// An empty store.
    pub fn new() -> Self {
        Self::default()
    }

    /// Insert or replace a user (a replaced user keeps its position).
    pub fn add(
        &self,
        user_id: &str,
        name: &str,
        color: &str,
        role: &str,
        initials: &str,
    ) -> UserPresence {
        let mut presence = UserPresence::new(user_id, name, color, role);
        presence.initials = initials.to_owned();
        let mut users = lock(&self.users);
        match users.iter_mut().find(|(id, _)| id == user_id) {
            Some(entry) => entry.1 = presence.clone(),
            None => users.push((user_id.to_owned(), presence.clone())),
        }
        presence
    }

    /// Apply `fields` to a user; `Ok(None)` when the user is absent. Every
    /// field is validated first, so a rejected value changes nothing.
    pub fn update(
        &self,
        user_id: &str,
        fields: &Map<String, Value>,
    ) -> Result<Option<UserPresence>, DeckMuxError> {
        let mut users = lock(&self.users);
        let Some((_, presence)) = users.iter_mut().find(|(id, _)| id == user_id) else {
            return Ok(None);
        };
        for (key, value) in fields {
            if !is_known_field(key) {
                return Err(DeckMuxError::UnknownField(key.clone()));
            }
            if key == "selection" || key == "pin" {
                validate_presence_dict(key, value)?;
            }
        }
        for (key, value) in fields {
            presence.set(key, value);
        }
        presence.last_activity_at = now();
        Ok(Some(presence.clone()))
    }

    /// Remove a user, returning it if it was present.
    pub fn remove(&self, user_id: &str) -> Option<UserPresence> {
        let mut users = lock(&self.users);
        let index = users.iter().position(|(id, _)| id == user_id)?;
        Some(users.remove(index).1)
    }

    /// A copy of one user's presence.
    pub fn get(&self, user_id: &str) -> Option<UserPresence> {
        lock(&self.users)
            .iter()
            .find(|(id, _)| id == user_id)
            .map(|(_, p)| p.clone())
    }

    /// Copies of all users.
    pub fn get_all(&self) -> Vec<UserPresence> {
        lock(&self.users).iter().map(|(_, p)| p.clone()).collect()
    }

    /// The current owner, if any.
    pub fn get_owner(&self) -> Option<UserPresence> {
        lock(&self.users)
            .iter()
            .find(|(_, p)| p.is_owner)
            .map(|(_, p)| p.clone())
    }

    /// Make `user_id` the sole owner.
    pub fn set_owner(&self, user_id: &str) {
        for (id, presence) in lock(&self.users).iter_mut() {
            presence.is_owner = id == user_id;
        }
    }

    /// Clear every owner flag.
    pub fn clear_owner(&self) {
        for (_, presence) in lock(&self.users).iter_mut() {
            presence.is_owner = false;
        }
    }

    /// Remove users idle longer than `threshold_s`, returning their ids.
    pub fn prune_idle(&self, threshold_s: f64) -> Vec<String> {
        let mut stale = Vec::new();
        lock(&self.users).retain(|(id, presence)| {
            let idle = presence.is_idle(threshold_s);
            if idle {
                stale.push(id.clone());
            }
            !idle
        });
        stale
    }

    /// A `presence_sync` naming every current user.
    pub fn get_sync_payload(&self, config: Message) -> Message {
        let users = lock(&self.users).iter().map(|(_, p)| p.to_dict()).collect();
        make_presence_sync(users, config)
    }

    /// The colors currently in use.
    pub fn taken_colors(&self) -> HashSet<String> {
        lock(&self.users)
            .iter()
            .map(|(_, p)| p.color.clone())
            .collect()
    }

    /// Number of users.
    pub fn count(&self) -> usize {
        lock(&self.users).len()
    }

    /// Test access for backdating a stored user.
    #[cfg(test)]
    pub(super) fn backdate(&self, user_id: &str, seconds: f64) {
        for (id, presence) in lock(&self.users).iter_mut() {
            if id == user_id {
                presence.last_activity_at = now() - seconds;
            }
        }
    }
}
