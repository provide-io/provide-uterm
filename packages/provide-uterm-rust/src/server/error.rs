// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! JSON answers and the refusals every route shares.

use axum::body::Body;
use axum::http::header::{CONTENT_TYPE, WWW_AUTHENTICATE};
use axum::http::{HeaderName, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use serde::Serialize;
use serde_json::{json, Map, Value};

use super::registry::RegistryError;
use crate::hub::PolicyGateError;
use crate::pycompat::{dumps, DumpsOptions};

/// Told to a client whose graphical console operation failed.
pub const GUI_FAILED: &str = "graphical console operation failed";
/// Told to a client whose hub operation failed.
pub const HUB_FAILED: &str = "hub operation did not complete";
/// Told to a client whose session could not be created.
pub const SESSION_FAILED: &str = "session could not be created";
/// Told to a client when nothing more specific applies.
pub const SERVER_FAILED: &str = "Internal Server Error";

/// `value` as a JSON response, in the reference's exact bytes: compact
/// separators, keys in insertion order, characters unescaped.
pub fn json_response(status: StatusCode, value: &Value) -> Response {
    let mut response = Response::new(Body::from(dumps(value, &DumpsOptions::WIRE)));
    *response.status_mut() = status;
    let headers = response.headers_mut();
    headers.insert(CONTENT_TYPE, HeaderValue::from_static("application/json"));
    response
}

/// [`json_response`] of anything that serialises.
///
/// # Errors
///
/// An internal error when `value` does not serialise.
pub fn json_of(status: StatusCode, value: &impl Serialize) -> Result<Response, ApiError> {
    serde_json::to_value(value)
        .map(|value| json_response(status, &value))
        .map_err(|error| ApiError::internal("encode_response", &error, SERVER_FAILED))
}

/// One entry of a 422's `detail`, as `FastAPI` writes it.
#[derive(Debug, Clone, PartialEq)]
pub struct Invalid {
    /// The rule broken, such as `int_parsing`.
    pub kind: &'static str,
    /// Where: `["query", "limit"]`.
    pub loc: Vec<Value>,
    /// For people.
    pub msg: String,
    /// What was sent.
    pub input: Value,
    /// The rule's parameters, if it has any.
    pub ctx: Option<Value>,
}

impl Invalid {
    fn to_value(&self) -> Value {
        let mut item = Map::new();
        item.insert("type".to_owned(), self.kind.into());
        item.insert("loc".to_owned(), self.loc.clone().into());
        item.insert("msg".to_owned(), self.msg.clone().into());
        item.insert("input".to_owned(), self.input.clone());
        if let Some(ctx) = &self.ctx {
            item.insert("ctx".to_owned(), ctx.clone());
        }
        Value::Object(item)
    }
}

/// A refusal: a status and a JSON body. Handlers return
/// `Result<Response, ApiError>` and use `?`.
#[derive(Debug, Clone, PartialEq)]
pub struct ApiError(Box<Refusal>);

#[derive(Debug, Clone, PartialEq)]
struct Refusal {
    status: StatusCode,
    body: Value,
    header: Option<(HeaderName, HeaderValue)>,
}

impl ApiError {
    /// A refusal with a body of its own.
    #[must_use]
    pub fn with_body(status: StatusCode, body: Value) -> Self {
        Self(Box::new(Refusal {
            status,
            body,
            header: None,
        }))
    }

    /// `{"detail": message}`, the envelope of the `/api` routes.
    #[must_use]
    pub fn detail(status: StatusCode, message: impl Into<String>) -> Self {
        Self::with_body(status, json!({"detail": message.into()}))
    }

    /// `{"error": message}`, the envelope of the `/worker` and fan-out routes.
    #[must_use]
    pub fn error(status: StatusCode, message: impl Into<String>) -> Self {
        Self::with_body(status, json!({"error": message.into()}))
    }

    /// 404 `{"detail": message}`.
    #[must_use]
    pub fn not_found(message: impl Into<String>) -> Self {
        Self::detail(StatusCode::NOT_FOUND, message)
    }

    /// 404 for a session nobody knows.
    #[must_use]
    pub fn unknown_session(session_id: &str) -> Self {
        Self::not_found(format!("unknown session: {session_id}"))
    }

    /// 403 `{"detail": message}`.
    #[must_use]
    pub fn forbidden(message: impl Into<String>) -> Self {
        Self::detail(StatusCode::FORBIDDEN, message)
    }

    /// 403 for a caller whose session rights do not reach.
    #[must_use]
    pub fn insufficient() -> Self {
        Self::forbidden("insufficient privileges")
    }

    /// 401 for a caller who is nobody.
    #[must_use]
    pub fn unauthenticated() -> Self {
        Self::detail(StatusCode::UNAUTHORIZED, "authentication required")
    }

    /// [`ApiError::unauthenticated`] for a WebSocket handshake.
    #[must_use]
    pub fn unauthenticated_websocket() -> Self {
        Self::unauthenticated().with_header(WWW_AUTHENTICATE, HeaderValue::from_static("Bearer"))
    }

    /// 422 `{"detail": message}`.
    #[must_use]
    pub fn unprocessable(message: impl Into<String>) -> Self {
        Self::detail(StatusCode::UNPROCESSABLE_ENTITY, message)
    }

    /// 422 with a list of what is wrong.
    #[must_use]
    pub fn invalid(items: &[Invalid]) -> Self {
        let items: Vec<Value> = items.iter().map(Invalid::to_value).collect();
        Self::with_body(StatusCode::UNPROCESSABLE_ENTITY, json!({"detail": items}))
    }

    /// 500 whose cause is logged and never sent: `operation` names it in the
    /// log, `public` is all the client reads.
    #[must_use]
    pub fn internal(operation: &str, cause: &dyn std::fmt::Display, public: &'static str) -> Self {
        super::log_error(&format!(
            "server_operation_failed operation={operation} error={cause}"
        ));
        Self::detail(StatusCode::INTERNAL_SERVER_ERROR, public)
    }

    /// 503 for a screen that cannot be shown, because nobody can say what must
    /// be hidden in it. The cause is logged.
    #[must_use]
    pub fn policy_unavailable(cause: &PolicyGateError) -> Self {
        super::log_error(&format!("output_policy_failed error={cause}"));
        Self::detail(StatusCode::SERVICE_UNAVAILABLE, "output policy unavailable")
    }

    /// 429 for a session that as many watch as may.
    #[must_use]
    pub fn too_many_watchers() -> Self {
        Self::detail(
            StatusCode::TOO_MANY_REQUESTS,
            "too many watchers of this session",
        )
    }

    /// What a registry failure on `session_id` means to a client.
    #[must_use]
    pub fn from_registry(session_id: &str, error: &RegistryError) -> Self {
        match error {
            RegistryError::Invalid(message) | RegistryError::EgressBlocked(message) => {
                Self::unprocessable(message.as_str())
            }
            RegistryError::Conflict(message) => {
                Self::detail(StatusCode::CONFLICT, message.as_str())
            }
            RegistryError::NotFound => Self::unknown_session(session_id),
            RegistryError::TooManyWatchers => Self::too_many_watchers(),
            RegistryError::PolicyUnavailable(cause) => Self::policy_unavailable(cause),
            RegistryError::Internal(cause) => Self::internal("session_registry", cause, HUB_FAILED),
        }
    }

    /// Adds a response header.
    #[must_use]
    pub fn with_header(mut self, name: HeaderName, value: HeaderValue) -> Self {
        self.0.header = Some((name, value));
        self
    }

    /// The status.
    #[must_use]
    pub fn status(&self) -> StatusCode {
        self.0.status
    }

    /// The body.
    #[must_use]
    pub fn body(&self) -> &Value {
        &self.0.body
    }
}

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        let mut response = json_response(self.0.status, &self.0.body);
        if let Some((name, value)) = self.0.header {
            response.headers_mut().insert(name, value);
        }
        response
    }
}
