// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Reading a `connector_config` mapping.

use serde_json::{Map, Value};

use super::ConnectorError;
use crate::pty::InputMode;
use crate::pycompat::str_repr;

type Result<T> = std::result::Result<T, ConnectorError>;

/// Longest text value accepted; a private key is the longest there is.
pub(super) const MAX_TEXT_BYTES: usize = 64 * 1024;

/// A connector's configuration, its keys known to be ones it has.
pub(super) struct Config<'a>(&'a Map<String, Value>);

pub(super) fn invalid(message: impl Into<String>) -> ConnectorError {
    ConnectorError::InvalidConfig(message.into())
}

impl<'a> Config<'a> {
    pub(super) fn new(
        kind: &'static str,
        config: &'a Map<String, Value>,
        allowed: &[&str],
    ) -> Result<Self> {
        let mut keys: Vec<String> = config
            .keys()
            .filter(|key| !allowed.contains(&key.as_str()))
            .cloned()
            .collect();
        if keys.is_empty() {
            return Ok(Self(config));
        }
        keys.sort();
        Err(ConnectorError::UnknownKeys { kind, keys })
    }

    /// A configuration whose keys somebody else checks.
    #[cfg(unix)]
    pub(super) fn unchecked(config: &'a Map<String, Value>) -> Self {
        Self(config)
    }

    /// A value, null being the same as none.
    pub(super) fn get(&self, key: &str) -> Option<&'a Value> {
        self.0.get(key).filter(|value| !value.is_null())
    }

    /// Text, empty being the same as none.
    pub(super) fn text(&self, key: &str) -> Result<Option<&'a str>> {
        match self.get(key) {
            None => Ok(None),
            Some(Value::String(text)) if text.len() > MAX_TEXT_BYTES => {
                Err(invalid(format!("connector_config.{key} is too long")))
            }
            Some(Value::String(text)) => Ok(Some(text.as_str()).filter(|text| !text.is_empty())),
            Some(_) => Err(invalid(format!("connector_config.{key} must be a string"))),
        }
    }

    pub(super) fn flag(&self, key: &str) -> Result<bool> {
        match self.get(key) {
            None => Ok(false),
            Some(Value::Bool(flag)) => Ok(*flag),
            Some(_) => Err(invalid(format!("connector_config.{key} must be a boolean"))),
        }
    }

    pub(super) fn input_mode(&self) -> Result<InputMode> {
        let Some(name) = self.text("input_mode")? else {
            return Ok(InputMode::default());
        };
        InputMode::from_name(name).ok_or_else(|| ConnectorError::InvalidMode(name.to_owned()))
    }

    /// A whole number from 1 to `max`: `2323`, `2323.0` or, as in the
    /// reference, `" 2323 "`.
    pub(super) fn number(&self, key: &str, default: u16, max: u16) -> Result<u16> {
        let Some(value) = self.get(key) else {
            return Ok(default);
        };
        let number = match value {
            Value::Number(number) => number.as_i64().or_else(|| whole(number.as_f64()?)),
            Value::String(text) => match text.trim().parse() {
                Ok(number) => Some(number),
                Err(_) if text.len() > 64 => None,
                Err(_) => {
                    return Err(invalid(format!(
                        "invalid literal for int() with base 10: {}",
                        str_repr(text)
                    )))
                }
            },
            _ => None,
        };
        number
            .and_then(|number| u16::try_from(number).ok())
            .filter(|number| (1..=max).contains(number))
            .ok_or_else(|| {
                invalid(format!(
                    "connector_config.{key} must be a whole number from 1 to {max}"
                ))
            })
    }

    /// An argv: a list of strings, or one string that is all of it.
    #[cfg(unix)]
    pub(super) fn argv(&self, key: &str) -> Result<Vec<String>> {
        let not_argv = || {
            invalid(format!(
                "connector_config.{key} must be a string or a list of strings"
            ))
        };
        match self.get(key) {
            Some(Value::Array(items)) => items
                .iter()
                .map(|item| item.as_str().map(str::to_owned).ok_or_else(not_argv))
                .collect(),
            Some(Value::String(_)) => Ok(self.text(key)?.map(str::to_owned).into_iter().collect()),
            Some(_) => Err(not_argv()),
            None => Ok(Vec::new()),
        }
    }
}

/// `number` if it is whole and small enough to be anything configured here.
fn whole(number: f64) -> Option<i64> {
    // Formatted rather than cast: a cast would say nothing about what it lost.
    (number.fract() == 0.0 && number.abs() < 1e9)
        .then(|| format!("{number:.0}").parse().ok())
        .flatten()
}
