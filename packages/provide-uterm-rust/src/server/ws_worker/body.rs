// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! The bridge's request bodies, read and refused the way pydantic does.

use serde_json::{json, Map, Value};

use crate::pycompat::lax_int;
use crate::server::{ApiError, BodyShape, Invalid, JsonBody};

const INPUT_MODE_PATTERN: &str = "^(hijack|open)$";

/// A body's fields, with everything wrong found in them so far. Unknown ones
/// are ignored.
pub(super) struct Fields {
    body: Map<String, Value>,
    invalid: Vec<Invalid>,
}

type Fault = (&'static str, String, Option<Value>);

fn fault(kind: &'static str, msg: &str) -> Fault {
    (kind, msg.to_owned(), None)
}

/// An integer in pydantic's lax mode.
fn read_int(value: &Value) -> Result<i64, Fault> {
    match value {
        Value::Bool(flag) => Ok(i64::from(*flag)),
        Value::Number(number) => match (number.as_i64(), number.as_f64()) {
            (Some(number), _) => Ok(number),
            (None, Some(number)) if number.fract() != 0.0 => Err(fault(
                "int_from_float",
                "Input should be a valid integer, got a number with a fractional part",
            )),
            // Whole but too large for an `i64`; no field allows as much.
            #[allow(clippy::cast_possible_truncation)]
            (None, Some(number)) => Ok(number as i64),
            (None, None) => Ok(i64::MAX),
        },
        Value::String(text) => lax_int(text).ok_or_else(|| {
            fault(
                "int_parsing",
                "Input should be a valid integer, unable to parse string as an integer",
            )
        }),
        _ => Err(fault("int_type", "Input should be a valid integer")),
    }
}

impl Fields {
    /// The body of a route that needs one.
    pub(super) fn required(body: JsonBody) -> Result<Self, ApiError> {
        body.object(BodyShape::Model).map(Self::new)
    }

    /// The body of a route that does not.
    pub(super) fn optional(body: JsonBody) -> Result<Self, ApiError> {
        let body = body.optional_object(BodyShape::Model)?;
        Ok(Self::new(body.unwrap_or_default()))
    }

    pub(super) fn new(body: Map<String, Value>) -> Self {
        Self {
            body,
            invalid: Vec::new(),
        }
    }

    fn refuse(&mut self, name: &str, input: Value, (kind, msg, ctx): Fault) {
        self.invalid.push(Invalid {
            kind,
            loc: vec!["body".into(), name.into()],
            msg,
            input,
            ctx,
        });
    }

    fn missing(&mut self, name: &str) {
        let input = Value::Object(self.body.clone());
        self.refuse(name, input, fault("missing", "Field required"));
    }

    /// An integer from `min` to `max`, or `default` when it is absent.
    pub(super) fn int(&mut self, name: &str, default: i64, min: i64, max: i64) -> i64 {
        let Some(input) = self.body.get(name).cloned() else {
            return default;
        };
        let fault = match read_int(&input) {
            Ok(value) if value < min => (
                "greater_than_equal",
                format!("Input should be greater than or equal to {min}"),
                Some(json!({"ge": min})),
            ),
            Ok(value) if value > max => (
                "less_than_equal",
                format!("Input should be less than or equal to {max}"),
                Some(json!({"le": max})),
            ),
            Ok(value) => return value,
            Err(fault) => fault,
        };
        self.refuse(name, input, fault);
        default
    }

    /// A text of at most `max` characters, if the field is there and is one.
    fn text(&mut self, name: &str, max: usize) -> Option<String> {
        let input = self.body.get(name)?.clone();
        let fault = match &input {
            Value::String(text) if text.chars().nth(max).is_none() => return Some(text.clone()),
            Value::String(_) => (
                "string_too_long",
                format!("String should have at most {max} characters"),
                Some(json!({"max_length": max})),
            ),
            _ => fault("string_type", "Input should be a valid string"),
        };
        self.refuse(name, input, fault);
        None
    }

    /// A text the body must have.
    pub(super) fn required_text(&mut self, name: &str, max: usize) -> String {
        if !self.body.contains_key(name) {
            self.missing(name);
        }
        self.text(name, max).unwrap_or_default()
    }

    /// A text that may be absent or null.
    pub(super) fn nullable_text(&mut self, name: &str, max: usize) -> Option<String> {
        self.body.get(name).filter(|value| !value.is_null())?;
        self.text(name, max)
    }

    /// Whom a lease is shown to belong to.
    pub(super) fn owner(&mut self) -> String {
        if !self.body.contains_key("owner") {
            return "operator".to_owned();
        }
        let owner = self.text("owner", 200);
        if owner.as_deref() == Some("") {
            let fault = (
                "string_too_short",
                "String should have at least 1 character".to_owned(),
                Some(json!({"min_length": 1})),
            );
            self.refuse("owner", "".into(), fault);
        }
        owner.unwrap_or_default()
    }

    /// `hijack` or `open`.
    pub(super) fn input_mode(&mut self) -> String {
        let mode = self.required_text("input_mode", usize::MAX);
        let is_text = self.body.get("input_mode").is_some_and(Value::is_string);
        if is_text && !matches!(mode.as_str(), "hijack" | "open") {
            let fault = (
                "string_pattern_mismatch",
                format!("String should match pattern '{INPUT_MODE_PATTERN}'"),
                Some(json!({"pattern": INPUT_MODE_PATTERN})),
            );
            self.refuse("input_mode", mode.clone().into(), fault);
        }
        mode
    }

    /// Whether everything read so far was fine: a 422 listing what was not.
    pub(super) fn check(&self) -> Result<(), ApiError> {
        if self.invalid.is_empty() {
            Ok(())
        } else {
            Err(ApiError::invalid(&self.invalid))
        }
    }
}
