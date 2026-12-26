// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Refuses what a web page asks that has no business with the manager.
//!
//! The manager starts and ends processes. A page of another site needs no
//! answer to do harm with a request, and a browser sends one to this machine
//! for any page there is. CORS only keeps the answer from the page, and a
//! WebSocket not even that, so such a request is refused before anything
//! happens.

use std::collections::BTreeSet;
use std::sync::Arc;

use axum::extract::{Request, State};
use axum::http::{header, HeaderMap, StatusCode};
use axum::middleware::Next;
use axum::response::Response;
use serde_json::json;

use super::auth::is_loopback_bind;
use super::http::error_response;
use super::log;

/// Lets through what no page of a foreign site sent.
pub(super) struct ForeignPageGate {
    /// The sites whose pages may use the manager, besides its own.
    allowed: BTreeSet<String>,
    /// Whether a request has to be for a name of this machine. Without a token,
    /// being on this machine is all that lets somebody in, and a site whose
    /// name is pointed at this machine has its pages ask from it.
    only_this_machine: bool,
}

/// An origin as two are compared: no slash at its end, and no case.
fn normalized(origin: &str) -> String {
    origin.trim_end_matches('/').to_lowercase()
}

/// Whether a `Host` header names this machine, and no name that is only pointed
/// at it: `name`, `name:port`, `[address]` or `[address]:port`.
fn is_this_machine(host: &str) -> bool {
    let (name, rest) = match host.strip_prefix('[') {
        Some(host) => host.split_once(']').unwrap_or_default(),
        None => host.split_at(host.find(':').unwrap_or(host.len())),
    };
    let port = rest.strip_prefix(':').unwrap_or(rest);
    let is_port = rest.is_empty() || rest.starts_with(':');
    is_port && port.bytes().all(|byte| byte.is_ascii_digit()) && is_loopback_bind(name)
}

impl ForeignPageGate {
    pub(super) fn new<'a>(
        allowed_origins: impl IntoIterator<Item = &'a String>,
        only_this_machine: bool,
    ) -> Self {
        let allowed = allowed_origins.into_iter().map(|origin| normalized(origin));
        Self {
            allowed: allowed.collect(),
            only_this_machine,
        }
    }

    /// What is wrong with a request, or `None`.
    fn refusal(&self, headers: &HeaderMap) -> Option<&'static str> {
        let text = |value: &header::HeaderValue| String::from_utf8_lossy(value.as_bytes()).into();
        let host: String = headers.get(header::HOST).map(text).unwrap_or_default();
        let host = host.trim();
        // The manager itself serves no TLS.
        let own = format!("http://{}", normalized(host));
        let mut origins = headers.get_all(header::ORIGIN).iter().map(text);
        let is_foreign = |origin: String| {
            let origin = normalized(&origin);
            origin != own && !self.allowed.contains(&origin)
        };
        if origins.any(is_foreign) {
            return Some("origin not allowed");
        }
        (self.only_this_machine && !is_this_machine(host)).then_some("host not allowed")
    }
}

/// The middleware. A WebSocket is refused before it is one.
pub(super) async fn refuse_foreign_pages(
    State(gate): State<Arc<ForeignPageGate>>,
    request: Request,
    next: Next,
) -> Response {
    let Some(refusal) = gate.refusal(request.headers()) else {
        return next.run(request).await;
    };
    log::warn(
        "foreign_page_refused",
        json!({"reason": refusal, "path": request.uri().path()}),
    );
    error_response(StatusCode::FORBIDDEN, refusal)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_names_of_this_machine() {
        for (host, want) in [
            ("localhost", true),
            ("LocalHost:2272", true),
            ("127.0.0.1", true),
            ("127.0.0.1:", true),
            ("[::1]", true),
            ("[::1]:80", true),
            ("", false),
            (":80", false),
            ("[]", false),
            ("::1", false),
            ("[::1", false),
            ("[::1]80", false),
            ("[::1]:8a", false),
            ("localhost:80:80", false),
            ("localhost:x", false),
            ("localhost.", false),
            ("localhost.evil.example", false),
            ("127.0.0.2", false),
            ("0.0.0.0", false),
        ] {
            assert_eq!(is_this_machine(host), want, "{host:?}");
        }
    }

    #[test]
    fn every_origin_of_a_request_has_to_be_allowed() {
        let gate = ForeignPageGate::new(&["https://Pages.example/".to_owned()], false);
        let refusal = |headers: &[(&'static str, &'static str)]| {
            let mut map = HeaderMap::new();
            for (name, value) in headers {
                map.append(*name, header::HeaderValue::from_static(value));
            }
            gate.refusal(&map)
        };
        let listed = ("origin", "https://pages.example");
        assert_eq!(refusal(&[listed]), None);
        assert_eq!(refusal(&[]), None, "no page sent it");
        let two = [listed, ("origin", "https://evil.example")];
        assert_eq!(refusal(&two), Some("origin not allowed"));
        let own = [
            ("host", "Manager.example"),
            ("origin", "http://manager.EXAMPLE"),
        ];
        assert_eq!(refusal(&own), None);
    }
}
