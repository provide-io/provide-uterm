// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! The audit log: who changed what, from where.

use std::collections::BTreeMap;
use std::convert::Infallible;

use axum::extract::FromRequestParts;
use axum::http::request::Parts;
use serde_json::{json, Value};

use crate::server::auth::Peer;
use crate::server::AppState;

const LOGGER: &str = "provide.uterm.audit";

/// The caller's address as audit records name it.
#[derive(Debug, Clone)]
pub(crate) struct SourceIp(String);

impl<S: Send + Sync> FromRequestParts<S> for SourceIp {
    type Rejection = Infallible;

    async fn from_request_parts(parts: &mut Parts, _: &S) -> Result<Self, Infallible> {
        let peer = parts.extensions.get::<Peer>();
        Ok(Self(peer.map_or_else(
            || "unknown".to_owned(),
            |Peer(address)| address.ip().to_canonical().to_string(),
        )))
    }
}

/// One audit record: `action`, the subject who did it, the session it was done
/// to (empty when none was) and the details, which must hold no secret.
#[derive(Debug)]
pub(crate) struct Audit<'a> {
    pub(crate) action: &'static str,
    pub(crate) principal: &'a str,
    pub(crate) session_id: &'a str,
    pub(crate) source: Option<&'a SourceIp>,
    pub(crate) detail: Value,
}

impl Audit<'_> {
    /// Writes the record. Names come from callers, so whatever could forge a
    /// log line is escaped in the text; the fields hold them as they are.
    pub(crate) fn log(self, state: &AppState) {
        let source = self.source.map_or("", |SourceIp(ip)| ip.as_str());
        let message = format!(
            "audit action={} principal={} session_id={} source_ip={source}",
            self.action,
            self.principal.escape_debug(),
            self.session_id.escape_debug(),
        );
        let fields = [
            ("audit", json!(true)),
            ("action", json!(self.action)),
            ("principal", json!(self.principal)),
            ("session_id", json!(self.session_id)),
            ("source_ip", json!(source)),
            ("detail", self.detail),
            ("ts", json!(state.clock.wall())),
        ];
        let fields: BTreeMap<String, Value> = fields
            .into_iter()
            .map(|(name, value)| (name.to_owned(), value))
            .collect();
        provide_telemetry::get_logger(Some(LOGGER)).info_fields(&message, &fields);
    }
}
