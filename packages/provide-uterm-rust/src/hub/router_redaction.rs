// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Redaction of terminal content (Go `hub/router_redaction.go`).
//!
//! Redaction happens at two points. Events are redacted with the built-in rules
//! when they enter the ring, so every reader of the ring, the event bus and the
//! APIs above them sees the same scrubbed copy. Live frames and snapshots stay
//! exact and are redacted per reader, by the rules of the output policy gate.

use std::collections::HashMap;
use std::sync::Arc;

use serde_json::Value;

use super::encode::{encode_browser_frame, kind};
use super::errors::PolicyGateError;
use super::eventbus::{py_text, Event};
use super::ext::Role;
use super::socket::BrowserConn;
use super::termhub::TermHub;
use crate::redaction::{redact_structure, StreamRedactor, StructureOptions};

fn redact_value(value: &Value, redactor: &StreamRedactor, key_aware: bool) -> Value {
    let options = StructureOptions {
        key_aware,
        ..StructureOptions::default()
    };
    redact_structure(value, &|text| redactor.redact(text), options)
}

/// Whether frames of this type carry terminal content.
pub(super) fn is_content(kind: &str) -> bool {
    matches!(kind, "term" | "snapshot" | "analysis")
}

/// A copy of `msg` with its terminal content redacted. Messages that carry none
/// are returned as they are.
#[must_use]
pub fn redact_frame_fields(msg: &Event, redactor: &StreamRedactor) -> Event {
    let mut out = msg.clone();
    let mut text = |key: &str| {
        let redacted = redactor.redact(&py_text(msg.get(key)));
        out.insert(key.to_owned(), Value::String(redacted));
    };
    let nested = match kind(msg) {
        "term" => {
            text("data");
            return out;
        }
        "snapshot" => {
            text("screen");
            if msg.get("raw_tail").is_some_and(Value::is_string) {
                text("raw_tail");
            }
            "prompt_detected"
        }
        "analysis" => {
            text("formatted");
            "raw"
        }
        _ => return out,
    };
    if let Some(value) = msg.get(nested) {
        out.insert(nested.to_owned(), redact_value(value, redactor, false));
    }
    out
}

/// Whether an event carries what the terminal showed, or somebody's words about
/// it.
pub(super) fn is_content_event(event: &Event) -> bool {
    is_content(kind(event)) || kind(event) == "annotation"
}

/// A copy of `event` with its content redacted as the frame it records would
/// be. An annotation has no fixed content field, so every string in it is.
pub(super) fn redact_event(event: &Event, redactor: &StreamRedactor) -> Event {
    let mut out = event.clone();
    let Some(Value::Object(data)) = event.get("data").filter(|_| is_content_event(event)) else {
        return out;
    };
    let redacted = if kind(event) == "annotation" {
        redact_value(&Value::Object(data.clone()), redactor, false)
    } else {
        // Redaction goes by a frame's type, which the event keeps beside it.
        let mut frame = data.clone();
        frame.insert("type".to_owned(), Value::from(kind(event)));
        let mut frame = redact_frame_fields(&frame, redactor);
        frame.retain(|name, _| data.contains_key(name));
        Value::Object(frame)
    };
    out.insert("data".to_owned(), redacted);
    out
}

/// `event` for somebody who only watches the session: without who did it, or
/// `None` if it is not for them. What waits for somebody's decision, and what
/// became of it, is for the people of the session, as the frames that say so are.
pub(super) fn without_people(mut event: Event) -> Option<Event> {
    if matches!(kind(&event), "terminal.fanout.hold" | "approval_resolved") {
        return None;
    }
    if let Some(Value::Object(data)) = event.get_mut("data") {
        data.retain(|name, _| !matches!(name.as_str(), "owner" | "principal" | "tenant_id"));
    }
    Some(event)
}

impl TermHub {
    /// The payload of an event as the ring may store it.
    pub(super) fn redact_event_payload(&self, event_type: &str, payload: Event) -> Event {
        let redactor = self.event_redactor();
        match event_type {
            "annotation" => match redact_value(&Value::Object(payload), redactor, true) {
                Value::Object(redacted) => redacted,
                _ => Event::new(),
            },
            // Data that is not text is no terminal output and keeps its type.
            "term" if !payload.get("data").is_some_and(Value::is_string) => payload,
            kind if is_content(kind) => {
                let own_type = payload.get("type").cloned();
                let mut frame = payload;
                frame.insert("type".to_owned(), Value::from(kind));
                let mut redacted = redact_frame_fields(&frame, redactor);
                match own_type {
                    Some(own_type) => redacted.insert("type".to_owned(), own_type),
                    None => redacted.shift_remove("type"),
                };
                redacted
            }
            _ => payload,
        }
    }

    /// The redactor for what `recipient` may read, `None` when it may read
    /// everything.
    pub(super) async fn redactor_for(
        &self,
        worker_id: &str,
        recipient: &BrowserConn,
    ) -> Result<Option<Arc<StreamRedactor>>, PolicyGateError> {
        let Some(gate) = &self.config().output_policy_gate else {
            return Ok(None);
        };
        let context = self
            .prepare_policy_context(recipient, worker_id, Some("output"))
            .await?;
        let rules = gate.get_redaction_rules(&context).await?;
        if rules.is_empty() {
            return Ok(None);
        }
        self.redactor(&rules).map(Some)
    }

    /// A content frame encoded for each role among `browsers`. The gate is
    /// asked once per role.
    pub(super) async fn payloads_by_role(
        &self,
        worker_id: &str,
        msg: &Event,
        browsers: &[(BrowserConn, Role)],
    ) -> Result<HashMap<Role, String>, PolicyGateError> {
        let mut by_role = HashMap::new();
        for (ws, role) in browsers {
            if !by_role.contains_key(role) {
                let payload = match self.redactor_for(worker_id, ws).await? {
                    Some(redactor) => encode_browser_frame(&redact_frame_fields(msg, &redactor)),
                    None => encode_browser_frame(msg),
                };
                by_role.insert(*role, payload);
            }
        }
        Ok(by_role)
    }

    /// A frame as `recipient` may read it.
    ///
    /// # Errors
    /// When the gate or identity provider fails: do not send the frame then.
    pub async fn redact_frame_for_recipient(
        &self,
        worker_id: &str,
        frame: &Event,
        recipient: &BrowserConn,
    ) -> Result<Event, PolicyGateError> {
        Ok(match self.redactor_for(worker_id, recipient).await? {
            Some(redactor) => redact_frame_fields(frame, &redactor),
            None => frame.clone(),
        })
    }

    /// A snapshot as `recipient` may read it, whether or not it is tagged as
    /// one.
    ///
    /// # Errors
    /// When the gate or identity provider fails: do not send the snapshot then.
    pub async fn redact_snapshot_for_recipient(
        &self,
        worker_id: &str,
        snapshot: &Event,
        recipient: &BrowserConn,
    ) -> Result<Event, PolicyGateError> {
        let Some(redactor) = self.redactor_for(worker_id, recipient).await? else {
            return Ok(snapshot.clone());
        };
        let mut tagged = snapshot.clone();
        tagged.insert("type".to_owned(), Value::from("snapshot"));
        Ok(redact_frame_fields(&tagged, &redactor))
    }

    /// Terminal text as `recipient` may read it.
    ///
    /// # Errors
    /// When the gate or identity provider fails: do not send the text then.
    pub async fn redact_texts_for_recipient(
        &self,
        worker_id: &str,
        texts: &[String],
        recipient: &BrowserConn,
    ) -> Result<Vec<String>, PolicyGateError> {
        Ok(match self.redactor_for(worker_id, recipient).await? {
            Some(redactor) => texts.iter().map(|text| redactor.redact(text)).collect(),
            None => texts.to_vec(),
        })
    }

    /// The newest snapshot of `worker_id`. Pass the `recipient` it is for; it is
    /// unredacted without one.
    ///
    /// # Errors
    /// When the gate or identity provider fails.
    pub async fn get_last_snapshot(
        &self,
        worker_id: &str,
        recipient: Option<&BrowserConn>,
    ) -> Result<Option<Event>, PolicyGateError> {
        let snapshot = {
            let state = self.registry.lock();
            state
                .workers
                .get(worker_id)
                .and_then(|st| st.last_snapshot.clone())
        };
        match (snapshot, recipient) {
            (None, _) => Ok(None),
            (Some(snapshot), None) => Ok(Some(snapshot.as_ref().clone())),
            (Some(snapshot), Some(recipient)) => self
                .redact_snapshot_for_recipient(worker_id, &snapshot, recipient)
                .await
                .map(Some),
        }
    }
}
