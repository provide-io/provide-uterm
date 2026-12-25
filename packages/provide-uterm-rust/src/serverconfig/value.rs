// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! The document a config is read from, whatever format it came in.

use std::fmt;
use std::ops::{Deref, DerefMut};

use indexmap::IndexMap;
use serde_json::{Map, Value};

use crate::pycompat::{float_repr, str_repr};

/// A table of settings, in document order.
pub type Table = IndexMap<String, ConfigValue>;

/// One value of a config document: TOML's types, plus the null that JSON has.
#[derive(Clone, PartialEq)]
pub enum ConfigValue {
    /// JSON's `null`. TOML has none.
    Null,
    /// A boolean.
    Bool(bool),
    /// A whole number.
    Int(i64),
    /// A number with a fraction or an exponent, or one too large for `Int`.
    Float(f64),
    /// Text.
    Str(String),
    /// A TOML date, time or both.
    Datetime(toml::value::Datetime),
    /// A list.
    List(Vec<ConfigValue>),
    /// A table.
    Table(Table),
}

impl ConfigValue {
    /// The name Python gives the type, as the reference's errors spell it.
    #[must_use]
    pub fn type_name(&self) -> &'static str {
        match self {
            Self::Null => "NoneType",
            Self::Bool(_) => "bool",
            Self::Int(_) => "int",
            Self::Float(_) => "float",
            Self::Str(_) => "str",
            Self::Datetime(value) => match (value.date, value.time) {
                (Some(_), Some(_)) => "datetime",
                (Some(_), None) => "date",
                _ => "time",
            },
            Self::List(_) => "list",
            Self::Table(_) => "dict",
        }
    }

    /// The table, if the value is one.
    #[must_use]
    pub fn as_table(&self) -> Option<&Table> {
        match self {
            Self::Table(table) => Some(table),
            _ => None,
        }
    }

    /// The value as JSON. A date becomes text; `None` if a number in it is
    /// not finite, which JSON cannot say.
    #[must_use]
    pub fn to_json(&self) -> Option<Value> {
        Some(match self {
            Self::Null => Value::Null,
            Self::Bool(value) => Value::Bool(*value),
            Self::Int(value) => Value::from(*value),
            Self::Float(value) => Value::Number(serde_json::Number::from_f64(*value)?),
            Self::Str(value) => Value::String(value.clone()),
            Self::Datetime(value) => Value::String(value.to_string()),
            Self::List(items) => {
                Value::Array(items.iter().map(Self::to_json).collect::<Option<_>>()?)
            }
            Self::Table(table) => Value::Object(table_to_json(table)?),
        })
    }

    /// `repr(value)`.
    pub(super) fn repr(&self) -> String {
        match self {
            Self::Null => "None".to_owned(),
            Self::Bool(true) => "True".to_owned(),
            Self::Bool(false) => "False".to_owned(),
            Self::Int(value) => value.to_string(),
            Self::Float(value) => float_repr(*value),
            Self::Str(value) => str_repr(value),
            Self::Datetime(value) => value.to_string(),
            // A container is a mistake wherever one is quoted; its content
            // may be anything, so only its type is.
            Self::List(_) | Self::Table(_) => format!("<{}>", self.type_name()),
        }
    }

    /// `str(value)`.
    pub(super) fn text(&self) -> String {
        match self {
            Self::Str(value) => value.clone(),
            other => other.repr(),
        }
    }
}

/// `None` if a number in the table is not finite.
pub(super) fn table_to_json(table: &Table) -> Option<Map<String, Value>> {
    let mut map = Map::new();
    for (key, value) in table {
        map.insert(key.clone(), value.to_json()?);
    }
    Some(map)
}

/// Shows types and table keys only: any value of a config may be a secret.
impl fmt::Debug for ConfigValue {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::List(items) => f.debug_list().entries(items).finish(),
            Self::Table(table) => f.debug_map().entries(table).finish(),
            other => write!(f, "<{}>", other.type_name()),
        }
    }
}

impl From<toml::Value> for ConfigValue {
    fn from(value: toml::Value) -> Self {
        match value {
            toml::Value::String(value) => Self::Str(value),
            toml::Value::Integer(value) => Self::Int(value),
            toml::Value::Float(value) => Self::Float(value),
            toml::Value::Boolean(value) => Self::Bool(value),
            toml::Value::Datetime(value) => Self::Datetime(value),
            toml::Value::Array(items) => Self::List(items.into_iter().map(Self::from).collect()),
            toml::Value::Table(table) => Self::Table(table_from_toml(table)),
        }
    }
}

pub(super) fn table_from_toml(table: toml::Table) -> Table {
    let entries = table.into_iter();
    entries.map(|(key, value)| (key, value.into())).collect()
}

impl From<&Value> for ConfigValue {
    fn from(value: &Value) -> Self {
        match value {
            Value::Null => Self::Null,
            Value::Bool(value) => Self::Bool(*value),
            Value::Number(number) => match number.as_i64() {
                Some(value) => Self::Int(value),
                // serde_json has already checked the spelling.
                None => Self::Float(number.as_f64().unwrap_or(f64::NAN)),
            },
            Value::String(value) => Self::Str(value.clone()),
            Value::Array(items) => Self::List(items.iter().map(Self::from).collect()),
            Value::Object(map) => Self::Table(
                map.iter()
                    .map(|(key, value)| (key.clone(), Self::from(value)))
                    .collect(),
            ),
        }
    }
}

/// Settings passed through to a connector (`host`, `port`, `password`, …).
///
/// `Debug` shows the names only: a connector's settings include credentials.
#[derive(Clone, Default, PartialEq)]
pub struct ConnectorConfig(pub Map<String, Value>);

impl Deref for ConnectorConfig {
    type Target = Map<String, Value>;

    fn deref(&self) -> &Self::Target {
        &self.0
    }
}

impl DerefMut for ConnectorConfig {
    fn deref_mut(&mut self) -> &mut Self::Target {
        &mut self.0
    }
}

impl fmt::Debug for ConnectorConfig {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_set().entries(self.0.keys()).finish()
    }
}
