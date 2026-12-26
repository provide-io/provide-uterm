// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Tool parameters: the schema they publish and the check they go through.
//!
//! One [`Param`] produces both, so a tool cannot accept what it does not
//! advertise. The schemas are those pydantic derives from the reference's
//! signatures, and values are coerced the way pydantic's lax mode does it: a
//! model that writes `"45"` for `45` is understood.

use std::fmt;

use serde_json::{json, Map, Value};

use crate::pycompat::loads_strict;
use thiserror::Error;

/// Most characters in one text argument.
pub const MAX_TEXT_CHARS: usize = 64 * 1024;
/// Most entries in one list argument.
pub const MAX_LIST_ITEMS: usize = 1000;

/// What a parameter holds.
#[derive(Debug, Clone, Copy)]
pub(super) enum Kind {
    Text,
    /// An integer refused outside this range.
    Integer(i64, i64),
    /// An integer moved into this range.
    Clamped(i64, i64),
    /// A number moved into this range.
    Number(f64, f64),
    TextList,
}

/// What happens when a parameter is left out.
#[derive(Debug, Clone, Copy)]
pub(super) enum Presence {
    Required,
    /// May be left out or null.
    Nullable,
    Text(&'static str),
    Integer(i64),
    Number(f64),
}

/// One tool parameter.
#[derive(Debug, Clone, Copy)]
pub(super) struct Param {
    pub(super) name: &'static str,
    pub(super) kind: Kind,
    pub(super) presence: Presence,
}

/// `worker_id` as pydantic titles it: `Worker Id`.
fn title(name: &str) -> String {
    let words = name.split('_').map(|word| {
        let mut chars = word.chars();
        chars
            .next()
            .map(|first| first.to_ascii_uppercase())
            .into_iter()
            .chain(chars)
            .collect::<String>()
    });
    words.collect::<Vec<_>>().join(" ")
}

impl Param {
    fn schema(&self) -> Value {
        let title = title(self.name);
        let kind = match self.kind {
            Kind::Text => "string",
            Kind::Integer(..) | Kind::Clamped(..) => "integer",
            Kind::Number(..) => "number",
            Kind::TextList => {
                return json!({"items": {"type": "string"}, "title": title, "type": "array"})
            }
        };
        let default = match self.presence {
            Presence::Required => return json!({"title": title, "type": kind}),
            Presence::Nullable => {
                return json!({
                    "anyOf": [{"type": kind}, {"type": "null"}],
                    "default": null,
                    "title": title,
                })
            }
            Presence::Text(text) => json!(text),
            Presence::Integer(number) => json!(number),
            Presence::Number(number) => json!(number),
        };
        json!({"default": default, "title": title, "type": kind})
    }

    /// The value used when the parameter is left out.
    fn default(&self) -> Option<Arg> {
        match self.presence {
            Presence::Required => None,
            Presence::Nullable => Some(Arg::Null),
            Presence::Text(text) => Some(Arg::Text(text.to_owned())),
            Presence::Integer(number) => Some(Arg::Integer(number)),
            Presence::Number(number) => Some(Arg::Number(number)),
        }
    }

    fn accept(&self, value: Value, issues: &mut Vec<ArgumentIssue>) -> Arg {
        let value = unwrap_json_text(self.kind, value);
        if value.is_null() && matches!(self.presence, Presence::Nullable) {
            return Arg::Null;
        }
        let accepted = match self.kind {
            Kind::Text => text(value).map(Arg::Text),
            Kind::Integer(low, high) => integer(&value).and_then(|n| within(n, low, high)),
            Kind::Clamped(low, high) => integer(&value).map(|n| {
                let n = n.clamp(low.into(), high.into());
                Arg::Integer(i64::try_from(n).unwrap_or(high))
            }),
            Kind::Number(low, high) => number(&value).map(|n| Arg::Number(n.clamp(low, high))),
            Kind::TextList => match value {
                Value::Array(items) if items.len() > MAX_LIST_ITEMS => Err(ArgumentFault::ListLong),
                Value::Array(items) => return self.accept_items(items, issues),
                _ => Err(ArgumentFault::ListType),
            },
        };
        accepted.unwrap_or_else(|fault| {
            issues.push(ArgumentIssue {
                location: self.name.to_owned(),
                fault,
            });
            Arg::Null
        })
    }

    fn accept_items(&self, items: Vec<Value>, issues: &mut Vec<ArgumentIssue>) -> Arg {
        let mut texts = Vec::with_capacity(items.len());
        for (index, item) in items.into_iter().enumerate() {
            match text(item) {
                Ok(text) => texts.push(text),
                Err(fault) => issues.push(ArgumentIssue {
                    location: format!("{}.{index}", self.name),
                    fault,
                }),
            }
        }
        Arg::TextList(texts)
    }
}

/// The JSON schema of a tool's arguments.
pub(super) fn input_schema(tool: &str, params: &[Param]) -> Map<String, Value> {
    let properties: Map<String, Value> = params
        .iter()
        .map(|param| (param.name.to_owned(), param.schema()))
        .collect();
    let required: Vec<&str> = params
        .iter()
        .filter(|param| matches!(param.presence, Presence::Required))
        .map(|param| param.name)
        .collect();
    let mut schema = Map::from_iter([("properties".to_owned(), Value::Object(properties))]);
    if !required.is_empty() {
        schema.insert("required".to_owned(), json!(required));
    }
    schema.insert("title".to_owned(), json!(format!("{tool}Arguments")));
    schema.insert("type".to_owned(), json!("object"));
    schema
}

/// What is wrong with one argument. It never repeats the value, which may be
/// a password.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Error)]
pub enum ArgumentFault {
    /// A required argument was left out.
    #[error("Field required")]
    Missing,
    /// Not a string.
    #[error("Input should be a valid string")]
    TextType,
    /// Longer than [`MAX_TEXT_CHARS`].
    #[error("String should have at most {MAX_TEXT_CHARS} characters")]
    TextLong,
    /// Not an integer.
    #[error("Input should be a valid integer")]
    IntegerType,
    /// Text that does not spell an integer.
    #[error("Input should be a valid integer, unable to parse string as an integer")]
    IntegerParsing,
    /// A number with a fraction.
    #[error("Input should be a valid integer, got a number with a fractional part")]
    IntegerFraction,
    /// Below the least value.
    #[error("Input should be greater than or equal to {0}")]
    TooSmall(i64),
    /// Above the greatest value.
    #[error("Input should be less than or equal to {0}")]
    TooLarge(i64),
    /// Not a number.
    #[error("Input should be a valid number")]
    NumberType,
    /// Text that does not spell a number.
    #[error("Input should be a valid number, unable to parse string as a number")]
    NumberParsing,
    /// Not-a-number.
    #[error("Input should be a finite number")]
    NumberFinite,
    /// Not a list.
    #[error("Input should be a valid list")]
    ListType,
    /// More than [`MAX_LIST_ITEMS`] entries.
    #[error("List should have at most {MAX_LIST_ITEMS} items after validation")]
    ListLong,
}

impl ArgumentFault {
    /// Pydantic's name for the fault.
    #[must_use]
    pub fn code(self) -> &'static str {
        match self {
            Self::Missing => "missing",
            Self::TextType => "string_type",
            Self::TextLong => "string_too_long",
            Self::IntegerType => "int_type",
            Self::IntegerParsing => "int_parsing",
            Self::IntegerFraction => "int_from_float",
            Self::TooSmall(_) => "greater_than_equal",
            Self::TooLarge(_) => "less_than_equal",
            Self::NumberType => "float_type",
            Self::NumberParsing => "float_parsing",
            Self::NumberFinite => "finite_number",
            Self::ListType => "list_type",
            Self::ListLong => "too_long",
        }
    }
}

/// One refused argument.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
#[error("{location}\n  {fault} [type={code}]", code = fault.code())]
pub struct ArgumentIssue {
    /// The argument, or `argument.index` inside a list.
    pub location: String,
    /// What is wrong with it.
    pub fault: ArgumentFault,
}

/// Everything wrong with a call's arguments, in the order of the schema.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub struct ArgumentError {
    /// The tool called.
    pub tool: &'static str,
    /// At least one issue.
    pub issues: Vec<ArgumentIssue>,
}

impl fmt::Display for ArgumentError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let count = self.issues.len();
        let plural = if count == 1 { "" } else { "s" };
        write!(
            f,
            "{count} validation error{plural} for {}Arguments",
            self.tool
        )?;
        self.issues
            .iter()
            .try_for_each(|issue| write!(f, "\n{issue}"))
    }
}

/// A checked argument.
#[derive(Debug, Clone, PartialEq)]
enum Arg {
    Null,
    Text(String),
    Integer(i64),
    Number(f64),
    TextList(Vec<String>),
}

/// A call's arguments after checking. A getter asked for another type than
/// the parameter's answers with an empty value.
pub(super) struct Args(Vec<(&'static str, Arg)>);

impl Args {
    /// Checks `given` against `params`. Arguments nobody declared are ignored,
    /// as in the reference.
    pub(super) fn parse(
        tool: &'static str,
        params: &[Param],
        mut given: Map<String, Value>,
    ) -> Result<Self, ArgumentError> {
        let mut issues = Vec::new();
        let mut args = Vec::with_capacity(params.len());
        for param in params {
            let arg = match given.remove(param.name) {
                Some(value) => param.accept(value, &mut issues),
                None => param.default().unwrap_or_else(|| {
                    issues.push(ArgumentIssue {
                        location: param.name.to_owned(),
                        fault: ArgumentFault::Missing,
                    });
                    Arg::Null
                }),
            };
            args.push((param.name, arg));
        }
        if issues.is_empty() {
            Ok(Self(args))
        } else {
            Err(ArgumentError { tool, issues })
        }
    }

    fn get(&self, name: &str) -> &Arg {
        self.0
            .iter()
            .find(|(known, _)| *known == name)
            .map_or(&Arg::Null, |(_, arg)| arg)
    }

    pub(super) fn opt_text(&self, name: &str) -> Option<&str> {
        match self.get(name) {
            Arg::Text(text) => Some(text),
            _ => None,
        }
    }

    pub(super) fn text(&self, name: &str) -> &str {
        self.opt_text(name).unwrap_or_default()
    }

    pub(super) fn opt_integer(&self, name: &str) -> Option<i64> {
        match self.get(name) {
            Arg::Integer(number) => Some(*number),
            _ => None,
        }
    }

    pub(super) fn integer(&self, name: &str) -> i64 {
        self.opt_integer(name).unwrap_or_default()
    }

    /// An integer whose range is within `u32`.
    pub(super) fn count(&self, name: &str) -> u32 {
        u32::try_from(self.integer(name)).unwrap_or_default()
    }

    /// A time in seconds, as whole milliseconds.
    pub(super) fn millis(&self, name: &str) -> u32 {
        let Arg::Number(seconds) = self.get(name) else {
            return 0;
        };
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
        // Reason: `int(seconds * 1000)`; the cast truncates and saturates.
        let millis = (seconds * 1000.0) as u32;
        millis
    }

    pub(super) fn texts(&self, name: &str) -> &[String] {
        match self.get(name) {
            Arg::TextList(texts) => texts,
            _ => &[],
        }
    }
}

/// Some clients send a list or `null` as JSON inside a string. The reference
/// SDK unwraps it, except where the text could be the value itself.
fn unwrap_json_text(kind: Kind, value: Value) -> Value {
    let Value::String(text) = &value else {
        return value;
    };
    if matches!(kind, Kind::Text) {
        return value;
    }
    match loads_strict(text.as_bytes()) {
        Ok(inner @ (Value::Null | Value::Array(_) | Value::Object(_))) => inner,
        _ => value,
    }
}

fn text(value: Value) -> Result<String, ArgumentFault> {
    match value {
        Value::String(text) if text.chars().nth(MAX_TEXT_CHARS).is_some() => {
            Err(ArgumentFault::TextLong)
        }
        Value::String(text) => Ok(text),
        _ => Err(ArgumentFault::TextType),
    }
}

fn within(number: i128, low: i64, high: i64) -> Result<Arg, ArgumentFault> {
    if number < low.into() {
        return Err(ArgumentFault::TooSmall(low));
    }
    i64::try_from(number)
        .ok()
        .filter(|number| *number <= high)
        .map(Arg::Integer)
        .ok_or(ArgumentFault::TooLarge(high))
}

/// An integer, saturated at the ends of `i128`.
fn integer(value: &Value) -> Result<i128, ArgumentFault> {
    match value {
        Value::Bool(flag) => Ok(i128::from(*flag)),
        Value::String(text) => parse_integer(text).ok_or(ArgumentFault::IntegerParsing),
        Value::Number(number) => {
            let literal = number.to_string();
            if let Some(number) = parse_integer(&literal) {
                return Ok(number);
            }
            let float: f64 = literal.parse().map_err(|_| ArgumentFault::IntegerType)?;
            if !float.is_finite() {
                return Err(ArgumentFault::NumberFinite);
            }
            if float.fract() != 0.0 {
                return Err(ArgumentFault::IntegerFraction);
            }
            #[allow(clippy::cast_possible_truncation)] // Reason: whole, and saturating.
            let whole = float as i128;
            Ok(whole)
        }
        _ => Err(ArgumentFault::IntegerType),
    }
}

/// `45`, `+45`, `1_000` or `45.0`.
fn parse_integer(text: &str) -> Option<i128> {
    let text = text.trim();
    let whole = match text.split_once('.') {
        Some((whole, zeros)) if zeros.bytes().all(|b| b == b'0') => whole,
        Some(_) => return None,
        None => text,
    };
    let (negative, digits) = match whole.strip_prefix('-') {
        Some(digits) => (true, digits),
        None => (false, whole.strip_prefix('+').unwrap_or(whole)),
    };
    let magnitude = ungroup(digits)?.bytes().try_fold(0_i128, |sum, b| {
        let digit = b.is_ascii_digit().then(|| i128::from(b - b'0'))?;
        Some(sum.saturating_mul(10).saturating_add(digit))
    })?;
    Some(if negative { -magnitude } else { magnitude })
}

/// Drops the `_` between digits; `None` when the text is empty or one is
/// anywhere else.
fn ungroup(digits: &str) -> Option<String> {
    let groups: Vec<&str> = digits.split('_').collect();
    let plain = !groups.iter().any(|group| group.is_empty());
    plain.then(|| groups.concat())
}

fn number(value: &Value) -> Result<f64, ArgumentFault> {
    let number = match value {
        Value::Bool(flag) => f64::from(u8::from(*flag)),
        Value::String(text) => ungroup(text.trim())
            .and_then(|text| text.parse().ok())
            .ok_or(ArgumentFault::NumberParsing)?,
        Value::Number(number) => number
            .to_string()
            .parse()
            .map_err(|_| ArgumentFault::NumberType)?,
        _ => return Err(ArgumentFault::NumberType),
    };
    if number.is_nan() {
        return Err(ArgumentFault::NumberFinite);
    }
    Ok(number)
}
