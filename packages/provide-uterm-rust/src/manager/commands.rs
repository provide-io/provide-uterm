// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! The one-slot command queue a manager keeps per agent, and its history.

use serde_json::Value;

use super::models::{as_int, object, AgentStatus, Object};

/// Commands remembered per agent.
pub(super) const MAX_HISTORY: usize = 25;

fn update_history(agent: &mut AgentStatus, seq: i64, updates: Object) {
    if seq <= 0 {
        return;
    }
    let newest = agent
        .manager_command_history
        .iter_mut()
        .rev()
        .find(|row| as_int(row.get("seq")) == seq);
    if let Some(row) = newest {
        row.extend(updates);
    }
}

fn append_history(agent: &mut AgentStatus, entry: Object) {
    let history = &mut agent.manager_command_history;
    history.push(entry);
    let excess = history.len().saturating_sub(MAX_HISTORY);
    history.drain(..excess);
}

fn clear_pending(agent: &mut AgentStatus) {
    agent.pending_command_seq = 0;
    agent.pending_command_type = None;
    agent.pending_command_payload = Object::new();
}

/// Queues a command, replacing one the worker has not picked up. Its number is
/// one no command before it had: a worker says with each report which one it
/// has, and is given none with that number.
pub(super) fn queue(agent: &mut AgentStatus, kind: &str, payload: &Object, now: f64) -> Object {
    let replaced = agent.pending_command_seq;
    let numbers = agent.manager_command_history.iter();
    let last = numbers.map(|row| as_int(row.get("seq"))).max();
    let seq = replaced.max(last.unwrap_or(0)).max(0).saturating_add(1);
    if replaced > 0 && pending_type(agent).is_some() {
        let updates = object! {"status": "replaced", "replaced_by": seq, "updated_at": now};
        update_history(agent, replaced, updates);
    }
    agent.pending_command_seq = seq;
    agent.pending_command_type = Some(kind.to_owned());
    agent.pending_command_payload.clone_from(payload);
    let replaces = (replaced > 0).then_some(replaced);
    append_history(
        agent,
        object! {
            "seq": seq,
            "type": kind,
            "payload": payload,
            "status": "queued",
            "queued_at": now,
            "updated_at": now,
            "replaces": replaces,
            "replaced_by": null,
            "cancelled_reason": null,
        },
    );
    object! {"seq": seq, "type": kind, "payload": payload, "replaces": replaces}
}

fn pending_type(agent: &AgentStatus) -> Option<&str> {
    agent
        .pending_command_type
        .as_deref()
        .filter(|kind| !kind.is_empty())
}

/// Withdraws the pending command, describing it, or `None` if there is none.
pub(super) fn cancel(agent: &mut AgentStatus, reason: &str, now: f64) -> Option<Object> {
    let seq = agent.pending_command_seq;
    if seq <= 0 {
        return None;
    }
    let kind = pending_type(agent)?.to_owned();
    let cancelled = object! {
        "seq": seq,
        "type": kind,
        "payload": agent.pending_command_payload,
        "cancelled_reason": reason,
    };
    let updates = object! {"status": "cancelled", "cancelled_reason": reason, "updated_at": now};
    update_history(agent, seq, updates);
    clear_pending(agent);
    Some(cancelled)
}

/// Clears the pending command once the worker reports having taken it.
pub(super) fn acknowledge(agent: &mut AgentStatus, ack_seq: i64, now: f64) {
    if ack_seq > 0 && ack_seq == agent.pending_command_seq {
        let updates = object! {"status": "acknowledged", "updated_at": now};
        update_history(agent, ack_seq, updates);
        clear_pending(agent);
    }
}

/// Drops the pending command without a history entry, before a respawned
/// process could read the very command that ended its predecessor.
pub(super) fn discard(agent: &mut AgentStatus) {
    clear_pending(agent);
}

/// The command to hand the worker in answer to its report.
pub(super) fn pending(agent: &AgentStatus, ack_seq: i64) -> Option<Value> {
    let seq = agent.pending_command_seq;
    let kind = pending_type(agent)?;
    (seq > 0 && seq != ack_seq).then(|| {
        Value::Object(object! {
            "seq": seq,
            "type": kind,
            "payload": agent.pending_command_payload,
        })
    })
}
