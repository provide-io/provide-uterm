// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! JSON request bodies.

use std::time::Duration;

use axum::body::Body;
use axum::extract::{FromRequest, Request};
use axum::http::header::CONTENT_TYPE;
use axum::http::StatusCode;
use http_body_util::{BodyExt as _, LengthLimitError, Limited};
use serde_json::{json, Map, Value};

use super::error::{ApiError, Invalid};
use crate::pycompat::loads;

/// Largest request body read, in bytes.
pub const MAX_BODY_BYTES: usize = 1024 * 1024;
/// How long a client has to send its body.
pub const BODY_TIMEOUT: Duration = Duration::from_secs(30);

/// Which of the reference's two ways of taking a body a route uses. They
/// answer a body that is not an object differently.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BodyShape {
    /// A plain `dict`: the session, profile and tunnel routes.
    Dict,
    /// A pydantic model: the bridge routes.
    Model,
}

/// A request body, at most [`MAX_BODY_BYTES`] long.
///
/// It is parsed only when its content type is JSON, so a form a foreign page
/// submits with the caller's cookies is never taken for one.
#[derive(Debug, Clone, PartialEq)]
pub struct JsonBody(Option<Value>);

impl JsonBody {
    /// The body; `None` when there was none.
    #[must_use]
    pub fn value(&self) -> Option<&Value> {
        self.0.as_ref()
    }

    /// The object the body must be.
    ///
    /// # Errors
    ///
    /// A 422 when it is absent or anything else.
    pub fn object(self, shape: BodyShape) -> Result<Map<String, Value>, ApiError> {
        let missing = Invalid {
            kind: "missing",
            loc: vec!["body".into()],
            msg: "Field required".to_owned(),
            input: Value::Null,
            ctx: None,
        };
        self.optional_object(shape)?
            .ok_or_else(|| ApiError::invalid(&[missing]))
    }

    /// The object the body must be if there is one. `null` counts as none.
    ///
    /// # Errors
    ///
    /// A 422 when it is anything else.
    pub fn optional_object(self, shape: BodyShape) -> Result<Option<Map<String, Value>>, ApiError> {
        let input = match self.0 {
            None | Some(Value::Null) => return Ok(None),
            Some(Value::Object(object)) => return Ok(Some(object)),
            Some(other) => other,
        };
        let (kind, msg) = match shape {
            BodyShape::Dict => ("dict_type", "Input should be a valid dictionary"),
            BodyShape::Model => (
                "model_attributes_type",
                "Input should be a valid dictionary or object to extract fields from",
            ),
        };
        Err(ApiError::invalid(&[Invalid {
            kind,
            loc: vec!["body".into()],
            msg: msg.to_owned(),
            input,
            ctx: None,
        }]))
    }
}

/// Reads a whole body, bounded in size and time.
///
/// # Errors
///
/// 413 when it is longer than `limit`, 408 when it takes longer than
/// [`BODY_TIMEOUT`], 400 when the connection breaks.
pub async fn read_body(body: Body, limit: usize) -> Result<Vec<u8>, ApiError> {
    let read = Limited::new(body, limit).collect();
    match tokio::time::timeout(BODY_TIMEOUT, read).await {
        Ok(Ok(body)) => Ok(body.to_bytes().into()),
        Ok(Err(error)) if error.is::<LengthLimitError>() => Err(ApiError::detail(
            StatusCode::PAYLOAD_TOO_LARGE,
            "request body too large",
        )),
        Ok(Err(_)) => Err(ApiError::detail(
            StatusCode::BAD_REQUEST,
            "request body could not be read",
        )),
        Err(_) => Err(ApiError::detail(
            StatusCode::REQUEST_TIMEOUT,
            "request body timed out",
        )),
    }
}

/// Whether a content type is `application/json` or `application/*+json`.
fn is_json(content_type: &str) -> bool {
    let essence = content_type.split(';').next().unwrap_or_default();
    let essence = essence.trim().to_ascii_lowercase();
    essence
        .strip_prefix("application/")
        .is_some_and(|subtype| subtype == "json" || subtype.ends_with("+json"))
}

impl<S: Send + Sync> FromRequest<S> for JsonBody {
    type Rejection = ApiError;

    async fn from_request(request: Request, _: &S) -> Result<Self, ApiError> {
        let content_type = request.headers().get(CONTENT_TYPE);
        let json = content_type.is_some_and(|value| value.to_str().is_ok_and(is_json));
        let bytes = read_body(request.into_body(), MAX_BODY_BYTES).await?;
        if bytes.is_empty() {
            return Ok(Self(None));
        }
        let text = String::from_utf8_lossy(&bytes);
        if !json {
            return Ok(Self(Some(text.into())));
        }
        // The error's own text is not Python's, so it is not passed on.
        loads(&text).map(|value| Self(Some(value))).map_err(|_| {
            ApiError::invalid(&[Invalid {
                kind: "json_invalid",
                loc: vec!["body".into()],
                msg: "JSON decode error".to_owned(),
                input: json!({}),
                ctx: None,
            }])
        })
    }
}
