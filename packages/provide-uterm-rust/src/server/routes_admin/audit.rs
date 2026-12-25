// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! The log line of an administrative action.

use std::convert::Infallible;
use std::fmt::Write as _;

use axum::extract::FromRequestParts;
use axum::http::request::Parts;

use crate::server::auth::Peer;
use crate::serverauth::Principal;

const LOGGER: &str = "provide.uterm.audit";

/// Where a request came from, for the audit log.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Source(String);

impl<S: Send + Sync> FromRequestParts<S> for Source {
    type Rejection = Infallible;

    async fn from_request_parts(parts: &mut Parts, _: &S) -> Result<Self, Infallible> {
        let peer = parts.extensions.get::<Peer>();
        Ok(Self(peer.map_or_else(
            || "unknown".to_owned(),
            |Peer(address)| address.ip().to_string(),
        )))
    }
}

impl Source {
    /// Logs that `principal` did `action`, with whatever else is worth
    /// knowing. Never pass a secret.
    pub(super) fn audit(
        &self,
        action: &str,
        principal: &Principal,
        session_id: &str,
        detail: &[(&str, &str)],
    ) {
        let line = line(action, &principal.subject_id, session_id, &self.0, detail);
        provide_telemetry::get_logger(Some(LOGGER)).info(&line);
    }
}

/// Values are escaped, so that none can forge a line or a field's end.
fn line(
    action: &str,
    principal: &str,
    session_id: &str,
    source_ip: &str,
    detail: &[(&str, &str)],
) -> String {
    let mut line = format!(
        "audit action={action} principal={} session_id={} source_ip={source_ip}",
        principal.escape_debug(),
        session_id.escape_debug(),
    );
    for (name, value) in detail {
        // Writing to a string cannot fail.
        let _ = write!(line, " {name}={}", value.escape_debug());
    }
    line
}

#[cfg(test)]
mod tests {
    use super::line;

    #[test]
    fn a_value_cannot_start_another_line() {
        let logged = line(
            "a.b",
            "eve\naudit action=x",
            "s",
            "127.0.0.1",
            &[("k", "v\r")],
        );
        assert_eq!(
            logged,
            "audit action=a.b principal=eve\\naudit action=x session_id=s source_ip=127.0.0.1 k=v\\r"
        );
    }
}
