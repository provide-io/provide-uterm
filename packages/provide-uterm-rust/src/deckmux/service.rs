// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Presence routing and control transfer (Python `_service.py`).

use std::collections::HashMap;
use std::sync::{Arc, Mutex, OnceLock};

use serde_json::{Map, Value};

use super::names::{generate_color, generate_initials, generate_name};
use super::presence::PresenceStore;
use super::protocol::{
    make_control_transfer, make_presence_leave, object, Message, QueueMode, TransferReason,
    MSG_CONTROL_REQUEST, MSG_PRESENCE_UPDATE, MSG_QUEUED_INPUT,
};
use super::transfer::TransferManager;
use super::{lock, DeckMuxError};

/// The one capability `DeckMux` needs from its host: deliver a message to every
/// browser watching a worker.
pub trait Broadcaster: Send + Sync {
    /// Deliver `msg`; report a failure as [`DeckMuxError::Broadcast`].
    ///
    /// # Errors
    /// Whatever prevented delivery.
    fn broadcast(&self, worker_id: &str, msg: &Message) -> Result<(), DeckMuxError>;
}

/// A browser connection with a stable, unique anonymous identity.
pub trait Conn {
    /// The id; it must never be derived from a reusable address or handle.
    fn deckmux_anon_id(&self) -> String;
}

/// An authenticated identity.
pub trait Principal {
    /// Stable subject id. It means somebody within a tenant alone.
    fn subject_id(&self) -> &str;

    /// Who this is among the people of every tenant.
    fn person(&self) -> String;

    /// Display name, when known.
    fn display_name(&self) -> Option<&str> {
        None
    }
}

/// An embeddable [`Conn`] holding a lazily minted random id.
#[derive(Debug, Default)]
pub struct AnonConn {
    id: OnceLock<String>,
}

impl Conn for AnonConn {
    fn deckmux_anon_id(&self) -> String {
        self.id
            .get_or_init(|| uuid::Uuid::new_v4().simple().to_string())
            .clone()
    }
}

/// Fields copied from a browser's `presence_update` into the store.
const PRESENCE_UPDATE_INPUT: [&str; 8] = [
    "scroll_line",
    "scroll_range",
    "total_lines",
    "selection",
    "pin",
    "typing",
    "cols",
    "rows",
];

/// Python truthiness of a JSON value.
fn truthy(value: &Value) -> bool {
    match value {
        Value::Null => false,
        Value::Bool(b) => *b,
        Value::Number(n) => n.as_f64() != Some(0.0),
        Value::String(s) => !s.is_empty(),
        Value::Array(a) => !a.is_empty(),
        Value::Object(o) => !o.is_empty(),
    }
}

fn update_message(mut dict: Message) -> Message {
    dict.insert("type".to_owned(), MSG_PRESENCE_UPDATE.into());
    dict
}

fn resolve_user_id(ws: &dyn Conn, principal: Option<&dyn Principal>) -> String {
    principal.map_or_else(|| ws.deckmux_anon_id(), Principal::person)
}

/// Owns the per-worker presence stores and transfer managers and routes the
/// browser-facing operations.
///
/// Somebody is present for as long as one of their connections is open, however
/// still they sit and however many tabs they have. A session's state goes with
/// the last connection.
pub struct DeckMuxPresence {
    hub: Arc<dyn Broadcaster>,
    /// Per worker, whose each open connection is, by the connection's own id.
    /// Held while somebody joins or leaves, and taken before the other locks.
    connections: Mutex<HashMap<String, HashMap<String, String>>>,
    presence_stores: Mutex<HashMap<String, Arc<PresenceStore>>>,
    transfer_managers: Mutex<HashMap<String, Arc<TransferManager>>>,
}

impl DeckMuxPresence {
    /// A service broadcasting through `hub`.
    #[must_use]
    pub fn new(hub: Arc<dyn Broadcaster>) -> Self {
        Self {
            hub,
            connections: Mutex::default(),
            presence_stores: Mutex::default(),
            transfer_managers: Mutex::default(),
        }
    }

    /// The presence store for a worker, created if needed.
    #[must_use]
    pub fn get_presence_store(&self, worker_id: &str) -> Arc<PresenceStore> {
        Arc::clone(
            lock(&self.presence_stores)
                .entry(worker_id.to_owned())
                .or_default(),
        )
    }

    /// The transfer manager for a worker. `config` (`auto_transfer_idle_s`,
    /// `keystroke_queue`) applies only when it is created.
    #[must_use]
    pub fn get_transfer_manager(
        &self,
        worker_id: &str,
        config: Option<&Map<String, Value>>,
    ) -> Arc<TransferManager> {
        let mut managers = lock(&self.transfer_managers);
        let manager = managers.entry(worker_id.to_owned()).or_insert_with(|| {
            let get = |key: &str| config.and_then(|c| c.get(key));
            let idle = get("auto_transfer_idle_s").map_or(30.0, |v| v.as_f64().unwrap_or(0.0));
            // As in Python, anything but "replay" behaves as display.
            let mode = get("keystroke_queue")
                .and_then(Value::as_str)
                .and_then(|s| s.parse().ok())
                .unwrap_or_default();
            // JSON numbers are finite or unrepresentable (read as 0).
            Arc::new(TransferManager::unchecked(idle, mode))
        });
        Arc::clone(manager)
    }

    /// Register a connecting browser and return the `presence_sync` for it,
    /// which is also broadcast when others are already present.
    ///
    /// # Errors
    /// The hub's [`DeckMuxError::Broadcast`].
    pub fn on_browser_connect(
        &self,
        worker_id: &str,
        ws: &dyn Conn,
        role: &str,
        principal: Option<&dyn Principal>,
    ) -> Result<Message, DeckMuxError> {
        let config = object([
            ("auto_transfer_idle_s", 30.into()),
            ("keystroke_queue", QueueMode::Display.as_str().into()),
        ]);
        self.connect_with_config(worker_id, ws, role, principal, config)
    }

    pub(crate) fn connect_with_config(
        &self,
        worker_id: &str,
        ws: &dyn Conn,
        role: &str,
        principal: Option<&dyn Principal>,
        config: Message,
    ) -> Result<Message, DeckMuxError> {
        let user_id = resolve_user_id(ws, principal);
        let name = match principal {
            Some(p) => p
                .display_name()
                .filter(|n| !n.is_empty())
                .unwrap_or_else(|| p.subject_id())
                .to_owned(),
            None => generate_name(&user_id),
        };
        let mut connections = lock(&self.connections);
        let store = self.get_presence_store(worker_id);
        connections
            .entry(worker_id.to_owned())
            .or_default()
            .insert(ws.deckmux_anon_id(), user_id.clone());
        // Another tab of theirs: what they hold and where they look stays.
        if !store.set_role(&user_id, role) {
            let color = generate_color(&user_id, &store.taken_colors());
            store.add(&user_id, &name, &color, role, &generate_initials(&name));
        }
        drop(connections);

        let result = store.get_sync_payload(config);
        if store.count() > 1 {
            self.hub.broadcast(worker_id, &result)?;
        }
        // Only this browser is told that it is this person. The list does not say
        // so: whoever has another tab open already is not the last one of it.
        let mut answer = result;
        answer.insert("your_id".to_owned(), user_id.into());
        Ok(answer)
    }

    /// Forget the connection of a disconnecting browser, broadcasting
    /// `presence_leave` if it was the last one of its user.
    ///
    /// # Errors
    /// The hub's [`DeckMuxError::Broadcast`].
    pub fn on_browser_disconnect(
        &self,
        worker_id: &str,
        ws: &dyn Conn,
    ) -> Result<(), DeckMuxError> {
        let mut connections = lock(&self.connections);
        let Some(open) = connections.get_mut(worker_id) else {
            return Ok(());
        };
        let Some(user_id) = open.remove(&ws.deckmux_anon_id()) else {
            return Ok(());
        };
        if open.values().any(|other| *other == user_id) {
            return Ok(());
        }
        if open.is_empty() {
            connections.remove(worker_id);
            lock(&self.presence_stores).remove(worker_id);
            lock(&self.transfer_managers).remove(worker_id);
        } else {
            self.get_presence_store(worker_id).remove(&user_id);
        }
        drop(connections);
        self.hub
            .broadcast(worker_id, &make_presence_leave(&user_id))
    }

    /// Route a `DeckMux` message from a browser; unknown types are ignored.
    ///
    /// # Errors
    /// The hub's [`DeckMuxError::Broadcast`].
    pub fn handle_message(
        &self,
        worker_id: &str,
        ws: &dyn Conn,
        msg: &Message,
        principal: Option<&dyn Principal>,
    ) -> Result<(), DeckMuxError> {
        let store = self.get_presence_store(worker_id);
        let user_id = resolve_user_id(ws, principal);
        match msg.get("type").and_then(Value::as_str) {
            Some(MSG_PRESENCE_UPDATE) => {
                self.handle_presence_update(worker_id, &store, &user_id, msg)
            }
            Some(MSG_QUEUED_INPUT) => self.handle_queued_input(worker_id, &store, &user_id, msg),
            Some(MSG_CONTROL_REQUEST) => self.handle_control_request(worker_id, &store, &user_id),
            _ => Ok(()),
        }
    }

    fn handle_presence_update(
        &self,
        worker_id: &str,
        store: &PresenceStore,
        user_id: &str,
        msg: &Message,
    ) -> Result<(), DeckMuxError> {
        let fields: Map<String, Value> = PRESENCE_UPDATE_INPUT
            .iter()
            .filter_map(|&k| msg.get(k).map(|v| (k.to_owned(), v.clone())))
            .collect();
        // A rejected selection/pin drops the whole update, as does an unknown
        // user.
        let Ok(Some(user)) = store.update(user_id, &fields) else {
            return Ok(());
        };
        self.hub
            .broadcast(worker_id, &update_message(user.to_dict()))?;
        let manager = self.get_transfer_manager(worker_id, None);
        if user.is_owner && fields.get("typing").is_some_and(truthy) {
            manager.reset_warning();
        }
        Ok(())
    }

    fn handle_queued_input(
        &self,
        worker_id: &str,
        store: &PresenceStore,
        user_id: &str,
        msg: &Message,
    ) -> Result<(), DeckMuxError> {
        let raw_keys = match msg.get("keys") {
            None => "",
            Some(Value::String(keys)) => keys,
            // What is no text is no keystroke.
            Some(_) => return Ok(()),
        };
        let display = self
            .get_transfer_manager(worker_id, None)
            .queue_keystroke(user_id, raw_keys);
        let fields = object([("queued_keys", display.into())]);
        match store.update(user_id, &fields)? {
            Some(user) => self
                .hub
                .broadcast(worker_id, &update_message(user.to_dict())),
            None => Ok(()),
        }
    }

    fn handle_control_request(
        &self,
        worker_id: &str,
        store: &PresenceStore,
        user_id: &str,
    ) -> Result<(), DeckMuxError> {
        match store.get_owner() {
            None => {
                store.set_owner(user_id);
                let msg = self
                    .get_transfer_manager(worker_id, None)
                    .build_transfer_message("", user_id, TransferReason::Handover);
                self.hub.broadcast(worker_id, &msg)
            }
            Some(owner) if owner.user_id == user_id => {
                store.clear_owner();
                let msg = make_control_transfer(user_id, "", TransferReason::Handover, "");
                self.hub.broadcast(worker_id, &msg)
            }
            // Another user owns: ignore.
            Some(_) => Ok(()),
        }
    }

    /// Whether a worker has `(a presence store, a transfer manager)`.
    #[cfg(test)]
    pub(super) fn has_state(&self, worker_id: &str) -> (bool, bool) {
        (
            lock(&self.presence_stores).contains_key(worker_id),
            lock(&self.transfer_managers).contains_key(worker_id),
        )
    }
}
