// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! What happens to every request around its handler.
//!
//! From the outside in: security headers, the WebSocket origin gate, CORS,
//! then the request id, the counters and the log line, then the router.

use std::panic::AssertUnwindSafe;
use std::sync::Arc;
use std::time::Instant;

use axum::extract::{MatchedPath, Request};
use axum::http::header::{HeaderName, ALLOW, CONTENT_TYPE, ORIGIN};
use axum::http::{HeaderMap, HeaderValue, Method, StatusCode};
use axum::middleware::{from_fn, Next};
use axum::response::{IntoResponse, Response};
use axum::Router;
use futures_util::FutureExt as _;
use hyper::service::Service as _;
use hyper_util::service::TowerToHyperService;
use provide_telemetry::{bind_propagation_context, PropagationContext};

use super::auth::is_websocket;
use super::body::with_whole_body;
use super::cors::Origins;
use super::error::{ApiError, SERVER_FAILED};
use super::state::AppState;
use crate::serverauth::{resolve_security_headers, Trace};
use crate::serverconfig::mount_prefix;

const REQUEST_ID: HeaderName = HeaderName::from_static("x-request-id");
/// Longest request id taken over from a client.
const MAX_REQUEST_ID_BYTES: usize = 128;

/// The id a request is answered with. HTTP handlers find it
/// in the request's extensions.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RequestId(pub String);

/// The router with everything around it.
pub(super) struct Site {
    state: AppState,
    router: TowerToHyperService<Router>,
    origins: Origins,
    security: Vec<(HeaderName, HeaderValue)>,
    /// Only below this do `HEAD` requests reach the router.
    assets: String,
}

impl Site {
    pub(super) fn new(state: AppState, router: Router) -> Arc<Self> {
        let security = resolve_security_headers(&state.config.security);
        let mut headers = Vec::with_capacity(security.len());
        for (name, value) in security {
            let name = HeaderName::from_bytes(name.as_bytes());
            if let (Ok(name), Ok(value)) = (name, HeaderValue::from_str(&value)) {
                headers.push((name, value));
            } else {
                super::log_error("security_header_invalid: a configured value cannot be sent");
            }
        }
        let assets = mount_prefix(&state.config.ui.assets_path);
        Arc::new(Self {
            origins: Origins::new(&state.config.server.allowed_origins),
            router: TowerToHyperService::new(router.layer(from_fn(carry_route))),
            security: headers,
            assets: format!("{assets}/"),
            state,
        })
    }

    /// Answers a request, as part of the trace its caller names.
    pub(super) async fn handle(self: Arc<Self>, request: Request) -> Response {
        let _trace = bind_propagation_context(caller_context(request.headers()));
        let mut response = self.answer(request).await;
        if response.status() != StatusCode::SWITCHING_PROTOCOLS {
            for (name, value) in &self.security {
                response.headers_mut().insert(name.clone(), value.clone());
            }
        }
        response
    }

    async fn answer(&self, request: Request) -> Response {
        if is_websocket(request.headers()) {
            if self.origins.admits_websocket(request.headers()) {
                return self.dispatch(request).await;
            }
            super::log_warn("websocket_origin_rejected");
            return ApiError::forbidden("origin not allowed").into_response();
        }
        let preflight = self.origins.preflight(request.method(), request.headers());
        if let Some(response) = preflight {
            return response;
        }
        let origin = request.headers().get(ORIGIN).cloned();
        let mut response = self.logged(request).await;
        self.origins
            .annotate(origin.as_ref(), response.headers_mut());
        response
    }

    async fn logged(&self, mut request: Request) -> Response {
        let id = request_id(request.headers());
        let method = request.method().clone();
        let method = match method.as_str() {
            name @ ("GET" | "POST" | "PUT" | "DELETE" | "PATCH" | "HEAD" | "OPTIONS") => name,
            _ => "OTHER",
        };
        request.extensions_mut().insert(RequestId(id.clone()));
        let started = Instant::now();
        let metrics = &self.state.metrics;
        metrics.inc("http_requests_total", 1);

        let mut response = match with_whole_body(request).await {
            Ok(request) => self.dispatch(request).await,
            Err(refusal) => refusal.into_response(),
        };

        let status = response.status();
        if status.is_server_error() {
            metrics.inc("http_requests_5xx_total", 1);
        } else if status.is_client_error() {
            metrics.inc("http_requests_4xx_total", 1);
        }
        if let Ok(id) = HeaderValue::from_str(&id) {
            response.headers_mut().insert(REQUEST_ID, id);
        }
        let route = response
            .extensions()
            .get::<MatchedPath>()
            .map_or("unmatched", MatchedPath::as_str);
        super::log_info(&format!(
            "http_request method={method} route={route} status={} duration_ms={:.2}",
            status.as_u16(),
            started.elapsed().as_secs_f64() * 1000.0,
        ));
        response
    }

    /// The router's answer. A handler that panics answers a 500 and takes
    /// nothing else down.
    async fn dispatch(&self, mut request: Request) -> Response {
        if let Some(response) = super::login_tickets::intercept_app_ticket(&self.state, &request) {
            return response;
        }
        if *request.method() == Method::HEAD && !request.uri().path().starts_with(&self.assets) {
            // axum serves HEAD wherever it serves GET; the reference does not.
            // No route has this method, so its paths answer 405.
            if let Ok(unrouted) = Method::from_bytes(b"HEAD-UNROUTED") {
                *request.method_mut() = unrouted;
            }
        }
        let call = AssertUnwindSafe(self.router.call(request)).catch_unwind();
        let response = match call.await {
            Ok(Ok(response)) => response,
            Ok(Err(never)) => match never {},
            Err(_) => {
                self.state.metrics.inc("http_requests_error_total", 1);
                super::log_error("http_request_failed: a handler panicked");
                ApiError::detail(StatusCode::INTERNAL_SERVER_ERROR, SERVER_FAILED).into_response()
            }
        };
        refuse_method(response)
    }
}

/// Gives the router's own 405 the reference's body and `Allow`: the methods
/// sorted, without the implied `HEAD`.
fn refuse_method(mut response: Response) -> Response {
    if response.status() != StatusCode::METHOD_NOT_ALLOWED {
        response.headers_mut().remove(ALLOW);
        return response;
    }
    if response.headers().contains_key(CONTENT_TYPE) {
        return response;
    }
    let refusal = ApiError::detail(StatusCode::METHOD_NOT_ALLOWED, "Method Not Allowed");
    let allow = response.headers().get(ALLOW);
    let allow = allow.and_then(|allow| allow.to_str().ok());
    let mut methods: Vec<&str> = allow
        .unwrap_or_default()
        .split(',')
        .map(str::trim)
        .filter(|method| !method.is_empty() && *method != "HEAD")
        .collect();
    methods.sort_unstable();
    match HeaderValue::from_str(&methods.join(", ")) {
        Ok(allow) => refusal.with_header(ALLOW, allow).into_response(),
        Err(_) => refusal.into_response(),
    }
}

/// Keep the router's template for logging without retaining the caller's path.
async fn carry_route(request: Request, next: Next) -> Response {
    let route = request.extensions().get::<MatchedPath>().cloned();
    let mut response = next.run(request).await;
    if let Some(route) = route {
        response.extensions_mut().insert(route);
    }
    response
}

/// Only one version-00 parent may supply correlation IDs. The caller cannot
/// supply arbitrary log fields via baggage or vendor state.
fn caller_context(headers: &HeaderMap) -> PropagationContext {
    let mut values = headers.get_all("traceparent").iter();
    let parent = values.next().and_then(|value| value.to_str().ok());
    Trace::extract(parent.filter(|_| values.next().is_none()))
}

/// Echo printable request IDs within the length limit.
fn request_id(headers: &HeaderMap) -> String {
    let sent = headers.get(REQUEST_ID).and_then(|id| id.to_str().ok());
    sent.filter(|id| !id.is_empty() && id.len() <= MAX_REQUEST_ID_BYTES)
        .filter(|id| id.bytes().all(|byte| byte.is_ascii_graphic()))
        .map_or_else(|| uuid::Uuid::new_v4().to_string(), str::to_owned)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_one_valid_traceparent_is_bound_without_caller_fields() {
        let corpus = std::fs::read_to_string("../../spec/telemetry_trace.json").unwrap();
        let rows: Vec<serde_json::Value> = serde_json::from_str(&corpus).unwrap();
        assert_eq!(rows.len(), 25);
        for row in rows {
            let mut headers = HeaderMap::new();
            for trace in row["headers"].as_array().unwrap() {
                headers.append("traceparent", trace.as_str().unwrap().parse().unwrap());
            }
            let context = caller_context(&headers);
            assert_eq!(context.traceparent.is_some(), row["accepted"], "{row}");
            if let Some(value) = context.traceparent {
                assert_eq!(value, row["headers"][0]);
            }
            headers.insert("baggage", HeaderValue::from_static("test=private"));
            headers.insert("tracestate", HeaderValue::from_static("test=private"));
            let context = caller_context(&headers);
            assert!(context.tracestate.is_none() && context.baggage.is_none());
        }
    }
}
