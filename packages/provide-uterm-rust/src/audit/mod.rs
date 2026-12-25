// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! The tamper-evident audit log: its records, writing it and verifying it.
//! Reference `provide.uterm.server.audit` and
//! `provide.uterm.server.audit_chain`.
//!
//! A server writes its log through an [`AuditChain`]; [`verify_audit_log`]
//! checks one, as `uterm audit verify` does.

mod canonical;
mod chain;
mod torn;
mod verify;

use std::collections::BTreeMap;

use serde_json::{json, Value};

pub use canonical::{canonical_payload, compute_record_hash};
pub use chain::{AuditChain, AuditChainError, AuditEvent};
pub use verify::{
    parse_record, verify_audit_log, verify_audit_log_through, verify_records, ChainVerifier,
    ExpectedHead, VerifyResult, GENESIS_HASH, MAX_AUDIT_LINE_BYTES, MAX_RECORD_DEPTH, RECORD_KEYS,
};

const LOGGER: &str = "provide.uterm.audit";

/// The log every audit record goes to, with a chain or without.
pub(crate) fn log() -> provide_telemetry::Logger {
    provide_telemetry::get_logger(Some(LOGGER))
}

/// Writes an event to the log. Names come from callers, so whatever could forge
/// a line is escaped in the text; the fields hold them as they are.
pub(crate) fn announce(event: &AuditEvent, now: f64) {
    let AuditEvent {
        action,
        principal,
        session_id,
        source_ip,
        detail,
    } = event;
    let message = format!(
        "audit action={action} principal={} session_id={} source_ip={source_ip}",
        principal.escape_debug(),
        session_id.escape_debug(),
    );
    let fields = [
        ("audit", json!(true)),
        ("action", json!(action)),
        ("principal", json!(principal)),
        ("session_id", json!(session_id)),
        ("source_ip", json!(source_ip)),
        ("detail", detail.clone()),
        ("ts", json!(now)),
    ];
    let fields: BTreeMap<String, Value> = fields
        .into_iter()
        .map(|(name, value)| (name.to_owned(), value))
        .collect();
    log().info_fields(&message, &fields);
}
