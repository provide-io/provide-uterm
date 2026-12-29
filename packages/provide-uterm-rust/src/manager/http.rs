// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Request reading, response envelopes and the middleware every route shares.

use std::collections::BTreeSet;
use std::sync::Arc;
use std::time::Duration;

use axum::extract::{FromRequest, Query, Request, State};
use axum::http::{header, HeaderValue, Method, StatusCode, Uri};
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};
use axum::Json;
use serde_json::Value;

use super::models::{object, Object};
use crate::pycompat::loads_strict;
use crate::server::{read_body, with_whole_body, MAX_BODY_BYTES};

/// Longest a request may take, from its headers to its response. Stopping a
/// full fleet takes seconds, not minutes.
const REQUEST_TIMEOUT: Duration = Duration::from_secs(60);

/// Reads a request body as a JSON object. An empty body, like `null`, is an
/// empty object; `None` means the body is anything else.
#[must_use]
pub fn decode_json_map(body: &[u8]) -> Option<Object> {
    if body.trim_ascii().is_empty() {
        return Some(Object::new());
    }
    match loads_strict(body).ok()? {
        Value::Object(map) => Some(map),
        Value::Null => Some(Object::new()),
        _ => None,
    }
}

/// The body of a request, whatever its content type; `None` when it is not a
/// JSON object, which each route answers in its own way.
pub(super) struct JsonBody(pub(super) Option<Object>);

impl<S: Send + Sync> FromRequest<S> for JsonBody {
    type Rejection = Response;

    async fn from_request(request: Request, _: &S) -> Result<Self, Response> {
        read_body(request.into_body(), MAX_BODY_BYTES)
            .await
            .map(|body| Self(decode_json_map(&body)))
            .map_err(IntoResponse::into_response)
    }
}

/// The first value of a query parameter.
pub(super) fn query_param(query: &str, name: &str) -> Option<String> {
    let uri = Uri::builder().path_and_query(format!("/?{query}")).build();
    let pairs = Query::<Vec<(String, String)>>::try_from_uri(&uri.ok()?).ok()?;
    pairs
        .0
        .into_iter()
        .find_map(|(key, value)| (key == name).then_some(value))
}

pub(super) fn ok(body: Object) -> Response {
    Json(Value::Object(body)).into_response()
}

pub(super) fn with_status(status: StatusCode, body: Object) -> Response {
    (status, Json(Value::Object(body))).into_response()
}

/// A route's refusal: `{"error": ...}`.
pub(super) fn error_response(status: StatusCode, message: &str) -> Response {
    with_status(status, object! {"error": message})
}

/// A refusal made before any route runs: `{"detail": ...}`, the envelope of
/// the reference's web framework. The two are deliberately distinct.
fn detail_response(status: StatusCode) -> Response {
    let detail = status.canonical_reason().unwrap_or_default();
    with_status(status, object! {"detail": detail})
}

pub(super) async fn not_found() -> Response {
    detail_response(StatusCode::NOT_FOUND)
}

pub(super) async fn method_not_allowed() -> Response {
    detail_response(StatusCode::METHOD_NOT_ALLOWED)
}

/// Refuses a body that is too long, whatever it is sent to.
pub(super) async fn limit_body(request: Request, next: Next) -> Response {
    match with_whole_body(request).await {
        Ok(request) => next.run(request).await,
        Err(refusal) => refusal.into_response(),
    }
}

/// Answers for a request that takes too long, dropping its handler.
pub(super) async fn limit_time(request: Request, next: Next) -> Response {
    tokio::time::timeout(REQUEST_TIMEOUT, next.run(request))
        .await
        .unwrap_or_else(|_| error_response(StatusCode::REQUEST_TIMEOUT, "request timed out"))
}

/// Credentialed CORS for the allowed origins. Every `OPTIONS` request is
/// answered here, so a preflight never needs a token.
pub(super) async fn cors(
    State(origins): State<Arc<BTreeSet<String>>>,
    request: Request,
    next: Next,
) -> Response {
    let is_preflight = request.method() == Method::OPTIONS;
    let origin = request
        .headers()
        .get(header::ORIGIN)
        .filter(|origin| origin.to_str().is_ok_and(|o| origins.contains(o)))
        .cloned();
    let mut response = if is_preflight {
        StatusCode::OK.into_response()
    } else {
        next.run(request).await
    };
    if let Some(origin) = origin {
        let headers = response.headers_mut();
        headers.insert(header::ACCESS_CONTROL_ALLOW_ORIGIN, origin);
        headers.insert(
            header::ACCESS_CONTROL_ALLOW_CREDENTIALS,
            HeaderValue::from_static("true"),
        );
        headers.insert(header::VARY, HeaderValue::from_static("Origin"));
        if is_preflight {
            headers.insert(
                header::ACCESS_CONTROL_ALLOW_METHODS,
                HeaderValue::from_static("GET, POST, PUT, DELETE, OPTIONS"),
            );
            headers.insert(
                header::ACCESS_CONTROL_ALLOW_HEADERS,
                HeaderValue::from_static("*"),
            );
        }
    }
    response
}
