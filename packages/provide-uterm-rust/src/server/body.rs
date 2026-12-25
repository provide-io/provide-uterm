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
use crate::pycompat::{loads, strip};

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

/// `text` with the numbers past every double that Python's `json` has names for
/// written as numbers, for each field to refuse in its own words. A `NaN` is
/// one of them here: there is no number to write it as.
fn spelled_out(text: &str) -> String {
    const NAMES: [(&str, &str); 3] = [
        ("NaN", " 1e999 "),
        ("Infinity", " 1e999 "),
        ("-Infinity", " -1e999 "),
    ];
    let mut out = String::with_capacity(text.len());
    let (mut rest, mut quoted) = (text, false);
    while let Some(next) = rest.chars().next() {
        let named = NAMES.iter().find(|(name, _)| rest.starts_with(name));
        let taken = if let Some((name, number)) = named.filter(|_| !quoted) {
            out.push_str(number);
            name.len()
        } else {
            quoted ^= next == '"';
            // What a backslash is before belongs to it.
            let characters = 1 + usize::from(next == '\\');
            let taken = rest.chars().take(characters).map(char::len_utf8).sum();
            out.push_str(rest.get(..taken).unwrap_or_default());
            taken
        };
        rest = rest.get(taken..).unwrap_or_default();
    }
    out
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
        let value = loads(&text).or_else(|_| loads(&spelled_out(&text)));
        // The error's own text is not Python's, so it is not passed on.
        value.map(|value| Self(Some(value))).map_err(|_| {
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

/// A whole number a client gives, as the reference's `int()` reads one:
/// digits as text will do, and a fraction is dropped. `None` when the key is
/// absent or `null`.
///
/// # Errors
///
/// A 422 for anything else, a boolean among it.
pub(super) fn whole_number(body: &Map<String, Value>, key: &str) -> Result<Option<i64>, ApiError> {
    let number = match body.get(key) {
        None | Some(Value::Null) => return Ok(None),
        Some(Value::String(text)) => python_int(text),
        Some(Value::Number(number)) => python_int(&number.to_string()).or_else(|| {
            let number = number.as_f64().filter(|number| number.is_finite())?;
            // `int()` drops the fraction. The cast saturates.
            #[allow(clippy::cast_possible_truncation)]
            let number = number as i64;
            Some(number)
        }),
        Some(_) => None,
    };
    match number {
        Some(number) => Ok(Some(number)),
        None => Err(ApiError::unprocessable(format!(
            "{key} must be a whole number"
        ))),
    }
}

/// A number a client gives, as the reference's `float()` reads one, or its
/// text. `None` when the key is absent or `null`.
///
/// # Errors
///
/// A 422 for anything else, a boolean among it, and for one that is not finite:
/// `NaN` compares false with every number, so a filter would let all through.
pub(super) fn finite_number(body: &Map<String, Value>, key: &str) -> Result<Option<f64>, ApiError> {
    let number = match body.get(key) {
        None | Some(Value::Null) => return Ok(None),
        Some(Value::Number(number)) => number.as_f64(),
        Some(Value::String(text)) => strip(text).parse().ok(),
        Some(_) => None,
    };
    let number = number.filter(|number| number.is_finite());
    let refused = || ApiError::unprocessable(format!("{key} must be a finite number"));
    number.map(Some).ok_or_else(refused)
}

/// `int(text)`: surrounding space, a sign, and single underscores between
/// digits are fine. One that does not fit counts as the nearest that does.
pub(super) fn python_int(text: &str) -> Option<i64> {
    let text = strip(text);
    let (negative, digits) = match text.strip_prefix('-') {
        Some(rest) => (true, rest),
        None => (false, text.strip_prefix('+').unwrap_or(text)),
    };
    let mut value: i64 = 0;
    let mut after_digit = false;
    for byte in digits.bytes() {
        match byte {
            b'0'..=b'9' => {
                value = value
                    .saturating_mul(10)
                    .saturating_add(i64::from(byte - b'0'));
                after_digit = true;
            }
            b'_' if after_digit => after_digit = false,
            _ => return None,
        }
    }
    after_digit.then_some(if negative { -value } else { value })
}

#[cfg(test)]
mod tests {
    use super::spelled_out;

    #[test]
    fn only_a_name_that_is_a_value_is_a_number() {
        let read = |text: &str| crate::pycompat::loads(&spelled_out(text)).ok();
        let same = |text: &str, as_if: &str| {
            assert_eq!(read(text), crate::pycompat::loads(as_if).ok(), "{text}");
            assert!(read(text).is_some(), "{text}");
        };
        same("NaN", "1e999");
        same("[NaN,Infinity, -Infinity ]", "[1e999,1e999,-1e999]");
        same(r#"{"NaN":NaN}"#, r#"{"NaN":1e999}"#);
        same(
            r#"["\"NaN","\\",NaN,"é\"Infinity"]"#,
            r#"["\"NaN","\\",1e999,"é\"Infinity"]"#,
        );
        for broken in [
            "-NaN",
            "1NaN",
            "NaN1",
            "- Infinity",
            "nan",
            "\"\\",
            "NaNNaN",
        ] {
            assert_eq!(read(broken), None, "{broken}");
        }
    }
}
