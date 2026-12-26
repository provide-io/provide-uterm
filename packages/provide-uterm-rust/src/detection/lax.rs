// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! The rules of a file by Pydantic's lax reading: a quoted number is a number,
//! and a table is never read from a list.

use serde::de::{DeserializeOwned, Error};
use serde::{Deserialize, Deserializer};
use serde_json::{Map, Value};

use crate::pycompat::{lax_flag, lax_number};

fn read<'de, D: Deserializer<'de>, T>(
    deserializer: D,
    what: &str,
    by: fn(&Value) -> Option<T>,
) -> Result<T, D::Error> {
    let value = Value::deserialize(deserializer)?;
    by(&value).ok_or_else(|| D::Error::custom(format!("expected {what}")))
}

pub(super) fn int<'de, D: Deserializer<'de>>(deserializer: D) -> Result<i64, D::Error> {
    read(deserializer, "an integer", lax_number)
}

pub(super) fn maybe_int<'de, D: Deserializer<'de>>(
    deserializer: D,
) -> Result<Option<i64>, D::Error> {
    read(deserializer, "an integer", |value| {
        if value.is_null() {
            Some(None)
        } else {
            lax_number(value).map(Some)
        }
    })
}

pub(super) fn flag<'de, D: Deserializer<'de>>(deserializer: D) -> Result<bool, D::Error> {
    read(deserializer, "a boolean", lax_flag)
}

/// One of `choices`.
pub(super) fn choice<'de, D: Deserializer<'de>>(
    deserializer: D,
    choices: &'static [&'static str],
) -> Result<String, D::Error> {
    let text = String::deserialize(deserializer)?;
    if choices.contains(&text.as_str()) {
        Ok(text)
    } else {
        Err(D::Error::unknown_variant(&text, choices))
    }
}

/// A `T` from a table. Derived code would read one from a list, too, and refuse
/// a key that is there twice, of which the last counts.
struct Table<T>(T);

impl<'de, T: DeserializeOwned> Deserialize<'de> for Table<T> {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let table = Map::deserialize(deserializer)?;
        let read = T::deserialize(Value::Object(table));
        read.map(Self).map_err(D::Error::custom)
    }
}

pub(super) fn table<'de, D: Deserializer<'de>, T: DeserializeOwned>(
    deserializer: D,
) -> Result<T, D::Error> {
    Table::deserialize(deserializer).map(|table| table.0)
}

pub(super) fn maybe_table<'de, D: Deserializer<'de>, T: DeserializeOwned>(
    deserializer: D,
) -> Result<Option<T>, D::Error> {
    let table = Option::<Table<T>>::deserialize(deserializer)?;
    Ok(table.map(|table| table.0))
}

pub(super) fn tables<'de, D: Deserializer<'de>, T: DeserializeOwned>(
    deserializer: D,
) -> Result<Vec<T>, D::Error> {
    let tables = Vec::<Table<T>>::deserialize(deserializer)?;
    Ok(tables.into_iter().map(|table| table.0).collect())
}
