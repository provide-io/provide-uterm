// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Which web pages may talk to the server: CORS for HTTP, and an origin gate
//! for WebSocket connections, which CORS does not cover.

use std::collections::HashSet;

use axum::body::Body;
use axum::http::header::{
    HeaderName, ACCESS_CONTROL_ALLOW_CREDENTIALS, ACCESS_CONTROL_ALLOW_HEADERS,
    ACCESS_CONTROL_ALLOW_METHODS, ACCESS_CONTROL_ALLOW_ORIGIN, ACCESS_CONTROL_MAX_AGE,
    ACCESS_CONTROL_REQUEST_HEADERS, ACCESS_CONTROL_REQUEST_METHOD, CONTENT_TYPE, HOST, ORIGIN,
    VARY,
};
use axum::http::{HeaderMap, HeaderValue, Method, StatusCode};
use axum::response::Response;

const PRIVATE_NETWORK: HeaderName =
    HeaderName::from_static("access-control-request-private-network");

const METHODS: [&str; 3] = ["GET", "POST", "OPTIONS"];
const ALLOW_METHODS: &str = "GET, POST, OPTIONS";
/// The always allowed request headers and the server's own, sorted.
const HEADERS: [&str; 6] = [
    "accept",
    "accept-language",
    "authorization",
    "content-language",
    "content-type",
    "x-request-id",
];
const ALLOW_HEADERS: &str =
    "Accept, Accept-Language, Authorization, Content-Language, Content-Type, X-Request-ID";
const PREFLIGHT_VARY: &str = "Origin, Access-Control-Request-Method, \
Access-Control-Request-Headers, Access-Control-Request-Private-Network";
/// How long a browser may cache a preflight answer, in seconds.
const MAX_AGE: &str = "600";

/// `server.allowed_origins`.
///
/// Both gates read the list the same way: without case and without a trailing
/// slash. The reference does so for WebSocket connections only, so there an origin written
/// with a slash never gets its CORS headers.
#[derive(Debug, Default)]
pub(super) struct Origins {
    allowed: HashSet<String>,
    any: bool,
}

fn normalized(origin: &str) -> String {
    origin.trim_end_matches('/').to_lowercase()
}

impl Origins {
    pub(super) fn new(allowed: &[String]) -> Self {
        let allowed: HashSet<String> = allowed.iter().map(|origin| normalized(origin)).collect();
        Self {
            any: allowed.contains("*"),
            allowed,
        }
    }

    fn lists(&self, origin: &HeaderValue) -> bool {
        self.any || matches!(origin.to_str(), Ok(text) if self.allowed.contains(&normalized(text)))
    }

    /// Whether a WebSocket handshake may go ahead: it names no origin, so no
    /// browser sent it, or this very server, or a listed one.
    pub(super) fn admits_websocket(&self, headers: &HeaderMap) -> bool {
        if self.any {
            return true;
        }
        let mut origins = headers.get_all(ORIGIN).iter();
        let Some(origin) = origins.next() else {
            return true;
        };
        // No browser sends two; which one counts would be a guess.
        if origins.next().is_some() {
            return false;
        }
        self.lists(origin) || is_same_origin(origin, headers)
    }

    /// The answer to a CORS preflight, if the request is one and CORS is on.
    pub(super) fn preflight(&self, method: &Method, headers: &HeaderMap) -> Option<Response> {
        if self.allowed.is_empty() || *method != Method::OPTIONS {
            return None;
        }
        let origin = headers.get(ORIGIN)?;
        let wanted = headers.get(ACCESS_CONTROL_REQUEST_METHOD)?;

        let mut refused = Vec::new();
        let listed = self.lists(origin);
        if !listed {
            refused.push("origin");
        }
        if !wanted
            .to_str()
            .is_ok_and(|wanted| METHODS.contains(&wanted))
        {
            refused.push("method");
        }
        if !allows_headers(headers.get(ACCESS_CONTROL_REQUEST_HEADERS)) {
            refused.push("headers");
        }
        if headers.get(PRIVATE_NETWORK).is_some_and(|v| v == "true") {
            refused.push("private-network");
        }

        let (status, text) = if refused.is_empty() {
            (StatusCode::OK, "OK".to_owned())
        } else {
            let refused = refused.join(", ");
            (
                StatusCode::BAD_REQUEST,
                format!("Disallowed CORS {refused}"),
            )
        };
        let mut response = Response::new(Body::from(text));
        *response.status_mut() = status;
        let answer = response.headers_mut();
        for (name, value) in [
            (VARY, PREFLIGHT_VARY),
            (ACCESS_CONTROL_ALLOW_METHODS, ALLOW_METHODS),
            (ACCESS_CONTROL_MAX_AGE, MAX_AGE),
            (ACCESS_CONTROL_ALLOW_HEADERS, ALLOW_HEADERS),
            (ACCESS_CONTROL_ALLOW_CREDENTIALS, "true"),
            (CONTENT_TYPE, "text/plain; charset=utf-8"),
        ] {
            answer.insert(name, HeaderValue::from_static(value));
        }
        if listed {
            answer.insert(ACCESS_CONTROL_ALLOW_ORIGIN, origin.clone());
        }
        Some(response)
    }

    /// Adds the CORS headers to an ordinary answer.
    pub(super) fn annotate(&self, origin: Option<&HeaderValue>, headers: &mut HeaderMap) {
        let Some(origin) = origin.filter(|_| !self.allowed.is_empty()) else {
            return;
        };
        headers.insert(
            ACCESS_CONTROL_ALLOW_CREDENTIALS,
            HeaderValue::from_static("true"),
        );
        headers.append(VARY, HeaderValue::from_static("Origin"));
        if self.lists(origin) {
            headers.insert(ACCESS_CONTROL_ALLOW_ORIGIN, origin.clone());
        }
    }
}

fn allows_headers(requested: Option<&HeaderValue>) -> bool {
    let Some(requested) = requested else {
        return true;
    };
    requested.to_str().is_ok_and(|names| {
        names
            .split(',')
            .all(|name| HEADERS.contains(&name.trim().to_lowercase().as_str()))
    })
}

/// Whether `origin` is this server as the client addressed it. The server
/// speaks plain HTTP; behind a proxy that adds TLS the public origin has to be
/// listed.
fn is_same_origin(origin: &HeaderValue, headers: &HeaderMap) -> bool {
    let host = headers.get(HOST).and_then(|host| host.to_str().ok());
    match (origin.to_str(), host) {
        (Ok(origin), Some(host)) if !host.trim().is_empty() => {
            normalized(origin) == format!("http://{}", normalized(host.trim()))
        }
        _ => false,
    }
}
