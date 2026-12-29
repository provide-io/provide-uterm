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
    ExpectedHead, VerifyResult, GENESIS_HASH, MAX_RECORD_DEPTH, RECORD_KEYS,
};

const LOGGER: &str = "provide.uterm.audit";

/// The log every audit record goes to, with a chain or without.
pub(crate) fn log() -> provide_telemetry::Logger {
    provide_telemetry::get_logger(Some(LOGGER))
}

/// The particulars of an event as the log shows them.
fn legible(detail: &Value) -> Value {
    match detail {
        Value::String(text) => legible_fingerprints(text).into(),
        Value::Array(items) => items.iter().map(legible).collect(),
        Value::Object(fields) => {
            let legible = fields
                .iter()
                .map(|(name, value)| (name.clone(), legible(value)));
            Value::Object(legible.collect())
        }
        other => other.clone(),
    }
}

/// How a fingerprint begins, and what is left of its 43 characters.
const FINGERPRINT: (&str, usize, usize) = ("SHA256:", 43, 32);

/// `text` as a log can hold it: the first 32 of the 43 characters of each key's
/// fingerprint. A whole one looks like a secret, and the logger would write
/// `***` in its place.
pub(crate) fn legible_fingerprints(text: &str) -> String {
    let (prefix, whole, kept) = FINGERPRINT;
    let mut parts = text.split(prefix);
    let mut legible = parts.next().unwrap_or_default().to_owned();
    for part in parts {
        let is_digest = |b: &u8| b.is_ascii_alphanumeric() || matches!(b, b'+' | b'/');
        let digest = part.bytes().take_while(is_digest).count();
        legible.push_str(prefix);
        match (part.get(..kept), part.get(whole..)) {
            (Some(start), Some(rest)) if digest == whole => {
                legible.extend([start, "...", rest]);
            }
            _ => legible.push_str(part),
        }
    }
    legible
}

/// A tenant in the text of a log line, or that there is none.
fn named(tenant_id: Option<&String>) -> String {
    tenant_id.map_or_else(|| "None".to_owned(), |id| id.escape_debug().to_string())
}

/// Writes an event to the log. Names come from callers, so whatever could forge
/// a line is escaped in the text; the fields hold them as they are.
pub(crate) fn announce(event: &AuditEvent, now: f64) {
    let AuditEvent {
        action,
        principal,
        tenant_id,
        session_id,
        session_tenant_id,
        source_ip,
        detail,
    } = event;
    let message = format!(
        "audit action={action} principal={} tenant_id={} session_id={} session_tenant_id={} source_ip={source_ip}",
        principal.escape_debug(),
        named(tenant_id.as_ref()),
        session_id.escape_debug(),
        named(session_tenant_id.as_ref()),
    );
    let fields = [
        ("audit", json!(true)),
        ("action", json!(action)),
        ("principal", json!(principal)),
        ("tenant_id", json!(tenant_id)),
        ("session_id", json!(session_id)),
        ("session_tenant_id", json!(session_tenant_id)),
        ("source_ip", json!(source_ip)),
        ("detail", legible(detail)),
        ("ts", json!(now)),
    ];
    let fields: BTreeMap<String, Value> = fields
        .into_iter()
        .map(|(name, value)| (name.to_owned(), value))
        .collect();
    log().info_fields(&message, &fields);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_fingerprint_is_shortened_for_the_log() {
        let digest = "CTwNg0kkB1F8e27RCrIyGuo9IPI/Imqgm8TR//IbGCs"; // pragma: allowlist secret
        let short = "SHA256:CTwNg0kkB1F8e27RCrIyGuo9IPI/Imqg...";
        let detail = json!({
            "fingerprint": format!("SHA256:{digest}"),
            "key": format!("of SHA256:{digest}, and SHA256:{digest}!"),
            "count": 5,
            "ssh_keys": [{"key_type": "ssh-rsa", "fingerprint": format!("SHA256:{digest}")}],
        });
        let want = json!({
            "fingerprint": short,
            "key": format!("of {short}, and {short}!"),
            "count": 5,
            "ssh_keys": [{"key_type": "ssh-rsa", "fingerprint": short}],
        });
        assert_eq!(legible(&detail), want);
        assert_eq!(legible(&json!([1])), json!([1]));
    }

    #[test]
    fn what_is_no_fingerprint_is_not_shortened() {
        for text in [
            "",
            "SHA256:",
            "SHA256:SHA256:",
            &format!("SHA256:{}", "a".repeat(42)),
            &format!("SHA256:{}", "a".repeat(44)),
            &format!("SHA256:{}\u{e9}", "a".repeat(42)),
            &format!("sha256:{}", "a".repeat(43)),
        ] {
            assert_eq!(legible_fingerprints(text), text);
        }
    }
}
