// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Query parameters, read and refused the way pydantic does.

use axum::extract::FromRequestParts;
use axum::http::request::Parts;
use serde_json::{json, Value};

use super::error::{ApiError, Invalid};

/// Most query parameters read; the rest are ignored.
const MAX_PARAMS: usize = 256;

/// The query string, with everything wrong found in it so far.
///
/// ```
/// # use provide_uterm::server::{ApiError, QueryParams};
/// # fn handler(mut query: QueryParams) -> Result<(), ApiError> {
/// let limit = query.int("limit", 200, 1, Some(500));
/// let after = query.int("after_seq", 0, 0, None);
/// query.check()?; // one 422 that lists every bad parameter
/// # Ok(())
/// # }
/// ```
#[derive(Debug, Default)]
pub struct QueryParams {
    pairs: Vec<(String, String)>,
    invalid: Vec<Invalid>,
}

impl QueryParams {
    /// Reads a query string.
    #[must_use]
    pub fn parse(query: &str) -> Self {
        let pairs = url::form_urlencoded::parse(query.as_bytes());
        Self {
            pairs: pairs
                .take(MAX_PARAMS)
                .map(|(k, v)| (k.into(), v.into()))
                .collect(),
            invalid: Vec::new(),
        }
    }

    /// A parameter as sent; the last one when it is repeated.
    #[must_use]
    pub fn raw(&self, name: &str) -> Option<&str> {
        let mut pairs = self.pairs.iter().rev();
        pairs.find_map(|(key, value)| (key == name).then_some(value.as_str()))
    }

    /// An integer from `min` to `max`, or `default` when it is absent. One
    /// that does not fit an `i64` counts as the nearest that does.
    pub fn int(&mut self, name: &str, default: i64, min: i64, max: Option<i64>) -> i64 {
        let Some(raw) = self.raw(name).map(str::to_owned) else {
            return default;
        };
        let fault = match parse_int(&raw) {
            None => (
                "int_parsing",
                "Input should be a valid integer, unable to parse string as an integer".to_owned(),
                None,
            ),
            Some(value) if value < min => (
                "greater_than_equal",
                format!("Input should be greater than or equal to {min}"),
                Some(json!({"ge": min})),
            ),
            Some(value) => match max.filter(|max| value > *max) {
                None => return value,
                Some(max) => (
                    "less_than_equal",
                    format!("Input should be less than or equal to {max}"),
                    Some(json!({"le": max})),
                ),
            },
        };
        let (kind, msg, ctx) = fault;
        self.refuse(name, kind, msg, &raw, ctx);
        default
    }

    /// Whether something is wanted, or `default` when it is absent.
    pub fn bool(&mut self, name: &str, default: bool) -> bool {
        let Some(raw) = self.raw(name).map(str::to_owned) else {
            return default;
        };
        match raw.to_ascii_lowercase().as_str() {
            "1" | "on" | "t" | "true" | "y" | "yes" => true,
            "0" | "off" | "f" | "false" | "n" | "no" => false,
            _ => {
                let msg = "Input should be a valid boolean, unable to interpret input";
                self.refuse(name, "bool_parsing", msg.to_owned(), &raw, None);
                default
            }
        }
    }

    /// A text of at most `max` characters, if there is one.
    pub fn text(&mut self, name: &str, max: usize) -> Option<String> {
        let raw = self.raw(name)?.to_owned();
        if raw.chars().nth(max).is_none() {
            return Some(raw);
        }
        let msg = format!("String should have at most {max} characters");
        let ctx = Some(json!({"max_length": max}));
        self.refuse(name, "string_too_long", msg, &raw, ctx);
        None
    }

    fn refuse(
        &mut self,
        name: &str,
        kind: &'static str,
        msg: String,
        raw: &str,
        ctx: Option<Value>,
    ) {
        self.invalid.push(Invalid {
            kind,
            loc: vec!["query".into(), name.into()],
            msg,
            input: raw.into(),
            ctx,
        });
    }

    /// Whether everything read so far was fine.
    ///
    /// # Errors
    ///
    /// A 422 listing every parameter that was not.
    pub fn check(&self) -> Result<(), ApiError> {
        if self.invalid.is_empty() {
            Ok(())
        } else {
            Err(ApiError::invalid(&self.invalid))
        }
    }
}

impl<S: Send + Sync> FromRequestParts<S> for QueryParams {
    type Rejection = std::convert::Infallible;

    async fn from_request_parts(parts: &mut Parts, _: &S) -> Result<Self, Self::Rejection> {
        Ok(Self::parse(parts.uri.query().unwrap_or_default()))
    }
}

/// An integer the way pydantic reads one from text: surrounding whitespace, a
/// sign, single underscores between digits and a fraction of zeros are fine.
fn parse_int(raw: &str) -> Option<i64> {
    let text = raw.trim();
    let (negative, text) = match text.strip_prefix('-') {
        Some(rest) => (true, rest),
        None => (false, text.strip_prefix('+').unwrap_or(text)),
    };
    let whole = match text.split_once('.') {
        Some((whole, zeros)) if !zeros.is_empty() && zeros.bytes().all(|b| b == b'0') => whole,
        Some(_) => return None,
        None => text,
    };
    let mut value: i64 = 0;
    let mut after_digit = false;
    for byte in whole.bytes() {
        match byte {
            b'0'..=b'9' => {
                let digit = i64::from(byte - b'0');
                value = value.saturating_mul(10).saturating_add(digit);
                after_digit = true;
            }
            b'_' if after_digit => after_digit = false,
            _ => return None,
        }
    }
    after_digit.then_some(if negative { -value } else { value })
}
