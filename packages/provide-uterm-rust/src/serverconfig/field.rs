// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Reading one setting, by Pydantic's lax rules.

use std::fmt;
use std::path::PathBuf;

use subtle::ConstantTimeEq as _;
use zeroize::Zeroizing;

use super::error::{ErrorDetail, ErrorKind, Loc};
use super::session::ConnectorTypes;
use super::value::{table_to_json, ConfigValue, ConnectorConfig, Table};
use crate::pycompat::float_repr;

/// A value read, or every refusal found on the way.
pub(crate) type Read<T> = Result<T, Vec<ErrorDetail>>;

/// A type a setting can have.
pub(crate) trait Field: Sized {
    fn read(value: &ConfigValue, known: &ConnectorTypes) -> Read<Self>;
    fn dump(&self) -> ConfigValue;
}

fn refuse<T>(kind: ErrorKind, message: &str) -> Read<T> {
    Err(vec![ErrorDetail::new(kind, message)])
}

/// Reads the settings of one table in order and collects the refusals.
pub(crate) struct Reader<'a> {
    table: &'a Table,
    known: &'a ConnectorTypes,
    fields: Vec<&'static str>,
    errors: Vec<ErrorDetail>,
}

impl<'a> Reader<'a> {
    pub(crate) fn new(
        value: &'a ConfigValue,
        model: &str,
        known: &'a ConnectorTypes,
    ) -> Read<Self> {
        let Some(table) = value.as_table() else {
            return refuse(
                ErrorKind::ModelType,
                &format!("Input should be a valid dictionary or instance of {model}"),
            );
        };
        Ok(Self {
            table,
            known,
            fields: Vec::new(),
            errors: Vec::new(),
        })
    }

    /// The setting's value, `None` once it has been refused. `check` sees
    /// only a value that was given, never the default.
    pub(crate) fn field<T: Field>(
        &mut self,
        name: &'static str,
        default: impl FnOnce() -> T,
        check: impl FnOnce(T) -> Result<T, ErrorDetail>,
    ) -> Option<T> {
        self.fields.push(name);
        let Some(value) = self.table.get(name) else {
            return Some(default());
        };
        let read =
            T::read(value, self.known).and_then(|value| check(value).map_err(|error| vec![error]));
        read.map_err(|errors| self.refuse(name, errors)).ok()
    }

    /// Like [`field`](Self::field), for a setting that must be there.
    pub(crate) fn required<T: Field + Default>(
        &mut self,
        name: &'static str,
        check: impl FnOnce(T) -> Result<T, ErrorDetail>,
    ) -> Option<T> {
        let read = self.field(name, T::default, check);
        if self.table.contains_key(name) {
            return read;
        }
        let missing = ErrorDetail::new(ErrorKind::Missing, "Field required");
        self.refuse(name, vec![missing]);
        None
    }

    fn refuse(&mut self, name: &str, errors: Vec<ErrorDetail>) {
        let under = |error: ErrorDetail| error.under(Loc::Key(name.to_owned()));
        self.errors.extend(errors.into_iter().map(under));
    }

    /// Refuses what nobody asked for, and gives every refusal.
    pub(crate) fn finish(mut self) -> Vec<ErrorDetail> {
        let table = self.table;
        for key in table.keys() {
            if !self.fields.contains(&key.as_str()) {
                let kind = ErrorKind::ExtraForbidden;
                let error = ErrorDetail::new(kind, "Extra inputs are not permitted");
                self.refuse(key, vec![error]);
            }
        }
        self.errors
    }
}

impl Field for String {
    fn read(value: &ConfigValue, _: &ConnectorTypes) -> Read<Self> {
        match value {
            ConfigValue::Str(value) => Ok(value.clone()),
            _ => refuse(ErrorKind::StringType, "Input should be a valid string"),
        }
    }

    fn dump(&self) -> ConfigValue {
        ConfigValue::Str(self.clone())
    }
}

/// A setting that must not be shown: `Debug` prints a placeholder, equality
/// takes the same time for equal lengths, and the memory is cleared on drop.
#[derive(Clone, Default, Eq)]
pub struct Secret(Zeroizing<String>);

impl Secret {
    /// Wraps a secret.
    #[must_use]
    pub fn new(value: impl Into<String>) -> Self {
        Self(Zeroizing::new(value.into()))
    }

    /// The secret itself.
    #[must_use]
    pub fn expose(&self) -> &str {
        &self.0
    }
}

impl From<&str> for Secret {
    fn from(value: &str) -> Self {
        Self::new(value)
    }
}

impl PartialEq for Secret {
    fn eq(&self, other: &Self) -> bool {
        self.0.as_bytes().ct_eq(other.0.as_bytes()).into()
    }
}

impl fmt::Debug for Secret {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("<redacted>")
    }
}

impl Field for Secret {
    fn read(value: &ConfigValue, known: &ConnectorTypes) -> Read<Self> {
        String::read(value, known).map(Self::new)
    }

    fn dump(&self) -> ConfigValue {
        ConfigValue::Str(self.expose().to_owned())
    }
}

impl Field for bool {
    fn read(value: &ConfigValue, _: &ConnectorTypes) -> Read<Self> {
        let parsed = match value {
            ConfigValue::Bool(value) => Some(*value),
            ConfigValue::Int(0) => Some(false),
            ConfigValue::Int(1) => Some(true),
            ConfigValue::Int(_) => None,
            ConfigValue::Float(value) if value.fract() == 0.0 => match *value {
                0.0 => Some(false),
                1.0 => Some(true),
                _ => None,
            },
            ConfigValue::Str(value) => match value.to_ascii_lowercase().as_str() {
                "1" | "true" | "t" | "yes" | "y" | "on" => Some(true),
                "0" | "false" | "f" | "no" | "n" | "off" => Some(false),
                _ => None,
            },
            _ => return refuse(ErrorKind::BoolType, "Input should be a valid boolean"),
        };
        parsed.map_or_else(
            || {
                refuse(
                    ErrorKind::BoolParsing,
                    "Input should be a valid boolean, unable to interpret input",
                )
            },
            Ok,
        )
    }

    fn dump(&self) -> ConfigValue {
        ConfigValue::Bool(*self)
    }
}

/// The digits of `text` without the `_` between them, or `None` if one is
/// not between digits.
fn without_separators(text: &str) -> Option<String> {
    let misplaced = text.starts_with('_') || text.ends_with('_') || text.contains("__");
    (!misplaced).then(|| text.replace('_', ""))
}

fn parse_int(text: &str) -> Read<i64> {
    const MESSAGE: &str = "Input should be a valid integer, unable to parse string as an integer";
    let text = text.trim();
    let (whole, zeros) = text.split_once('.').unwrap_or((text, "0"));
    let digits = whole.strip_prefix(['+', '-']).unwrap_or(whole);
    let digits = without_separators(digits).unwrap_or_default();
    let zeros_only = !zeros.is_empty() && zeros.bytes().all(|b| b == b'0');
    if digits.is_empty() || !digits.bytes().all(|b| b.is_ascii_digit()) || !zeros_only {
        return refuse(ErrorKind::IntParsing, MESSAGE);
    }
    let sign = if whole.starts_with('-') { "-" } else { "" };
    format!("{sign}{digits}").parse().or_else(|_| too_large())
}

fn too_large<T>() -> Read<T> {
    refuse(
        ErrorKind::IntParsingSize,
        "Unable to parse input string as an integer, exceeded maximum size",
    )
}

/// 2^63, the first whole number above every `i64`.
const I64_END: f64 = 9.223_372_036_854_776e18;

impl Field for i64 {
    fn read(value: &ConfigValue, _: &ConnectorTypes) -> Read<Self> {
        match value {
            ConfigValue::Int(value) => Ok(*value),
            ConfigValue::Bool(value) => Ok(i64::from(*value)),
            ConfigValue::Str(value) => parse_int(value),
            ConfigValue::Float(value) if !value.is_finite() => {
                refuse(ErrorKind::FiniteNumber, "Input should be a finite number")
            }
            ConfigValue::Float(value) if value.fract() != 0.0 => refuse(
                ErrorKind::IntFromFloat,
                "Input should be a valid integer, got a number with a fractional part",
            ),
            ConfigValue::Float(value) if *value < -I64_END || *value >= I64_END => too_large(),
            #[allow(clippy::cast_possible_truncation)] // whole and in range
            ConfigValue::Float(value) => Ok(*value as i64),
            _ => refuse(ErrorKind::IntType, "Input should be a valid integer"),
        }
    }

    fn dump(&self) -> ConfigValue {
        ConfigValue::Int(*self)
    }
}

/// A whole number that must fit a smaller type, refused as Pydantic refuses
/// one outside a declared range.
fn read_narrow<T: TryFrom<i64>>(value: &ConfigValue, known: &ConnectorTypes, max: i64) -> Read<T> {
    let value = i64::read(value, known)?;
    T::try_from(value).or_else(|_| {
        if value < 0 {
            let message = "Input should be greater than or equal to 0";
            return refuse(ErrorKind::GreaterThanEqual, message);
        }
        let message = format!("Input should be less than or equal to {max}");
        refuse(ErrorKind::LessThanEqual, &message)
    })
}

impl Field for u16 {
    fn read(value: &ConfigValue, known: &ConnectorTypes) -> Read<Self> {
        read_narrow(value, known, Self::MAX.into())
    }

    fn dump(&self) -> ConfigValue {
        ConfigValue::Int((*self).into())
    }
}

impl Field for u32 {
    fn read(value: &ConfigValue, known: &ConnectorTypes) -> Read<Self> {
        read_narrow(value, known, Self::MAX.into())
    }

    fn dump(&self) -> ConfigValue {
        ConfigValue::Int((*self).into())
    }
}

impl Field for f64 {
    fn read(value: &ConfigValue, _: &ConnectorTypes) -> Read<Self> {
        match value {
            ConfigValue::Float(value) => Ok(*value),
            #[allow(clippy::cast_precision_loss)] // as Python's float()
            ConfigValue::Int(value) => Ok(*value as f64),
            ConfigValue::Bool(value) => Ok(f64::from(u8::from(*value))),
            ConfigValue::Str(value) => without_separators(value.trim())
                .and_then(|text| text.parse().ok())
                .map_or_else(
                    || {
                        refuse(
                            ErrorKind::FloatParsing,
                            "Input should be a valid number, unable to parse string as a number",
                        )
                    },
                    Ok,
                ),
            _ => refuse(ErrorKind::FloatType, "Input should be a valid number"),
        }
    }

    fn dump(&self) -> ConfigValue {
        ConfigValue::Float(*self)
    }
}

impl<T: Field> Field for Option<T> {
    fn read(value: &ConfigValue, known: &ConnectorTypes) -> Read<Self> {
        match value {
            ConfigValue::Null => Ok(None),
            value => T::read(value, known).map(Some),
        }
    }

    fn dump(&self) -> ConfigValue {
        self.as_ref().map_or(ConfigValue::Null, T::dump)
    }
}

impl<T: Field> Field for Vec<T> {
    fn read(value: &ConfigValue, known: &ConnectorTypes) -> Read<Self> {
        let ConfigValue::List(items) = value else {
            return refuse(ErrorKind::ListType, "Input should be a valid list");
        };
        let mut read = Vec::with_capacity(items.len());
        let mut errors = Vec::new();
        for (index, item) in items.iter().enumerate() {
            match T::read(item, known) {
                Ok(item) => read.push(item),
                Err(found) => {
                    errors.extend(
                        found
                            .into_iter()
                            .map(|error| error.under(Loc::Index(index))),
                    );
                }
            }
        }
        if errors.is_empty() {
            Ok(read)
        } else {
            Err(errors)
        }
    }

    fn dump(&self) -> ConfigValue {
        ConfigValue::List(self.iter().map(T::dump).collect())
    }
}

impl Field for ConnectorConfig {
    fn read(value: &ConfigValue, _: &ConnectorTypes) -> Read<Self> {
        let Some(table) = value.as_table() else {
            return refuse(ErrorKind::DictType, "Input should be a valid dictionary");
        };
        table_to_json(table).map(Self).ok_or_else(|| {
            vec![ErrorDetail::new(
                ErrorKind::FiniteNumber,
                "Input should be a finite number",
            )]
        })
    }

    fn dump(&self) -> ConfigValue {
        let entries = self.0.iter();
        ConfigValue::Table(entries.map(|(k, v)| (k.clone(), v.into())).collect())
    }
}

impl Field for PathBuf {
    fn read(value: &ConfigValue, _: &ConnectorTypes) -> Read<Self> {
        match value {
            ConfigValue::Str(value) if value.contains('\0') => {
                Err(vec![ErrorDetail::value("a path must not contain a NUL")])
            }
            ConfigValue::Str(value) => Ok(PathBuf::from(normal_path(value))),
            _ => refuse(
                ErrorKind::PathType,
                "Input is not a valid path for <class 'pathlib._local.Path'>",
            ),
        }
    }

    fn dump(&self) -> ConfigValue {
        ConfigValue::Str(self.display().to_string())
    }
}

/// `str(Path(text))`: single separators, no `.` steps, `..` kept, and `.` for
/// nothing. POSIX keeps exactly two leading slashes.
fn normal_path(text: &str) -> String {
    let root = match text.bytes().take_while(|&b| b == b'/').count() {
        0 => "",
        2 => "//",
        _ => "/",
    };
    let steps: Vec<&str> = text
        .split('/')
        .filter(|step| !matches!(*step, "" | "."))
        .collect();
    if root.is_empty() && steps.is_empty() {
        return ".".to_owned();
    }
    format!("{root}{}", steps.join("/"))
}

/// One of a fixed set of spellings.
pub(crate) fn read_choice<T: Copy>(value: &ConfigValue, choices: &[(&str, T)]) -> Read<T> {
    let found = match value {
        ConfigValue::Str(text) => choices.iter().find(|(choice, _)| choice == text),
        _ => None,
    };
    found.map(|&(_, value)| value).ok_or_else(|| {
        let quoted: Vec<String> = choices
            .iter()
            .map(|(text, _)| format!("'{text}'"))
            .collect();
        let list = match quoted.split_last() {
            Some((last, rest)) if !rest.is_empty() => format!("{} or {last}", rest.join(", ")),
            _ => quoted.concat(),
        };
        vec![ErrorDetail::new(
            ErrorKind::LiteralError,
            format!("Input should be {list}"),
        )]
    })
}

/// A check for a number of seconds: finite and not negative, which every
/// timer needs. The reference takes any float and fails when it is used.
pub(super) fn seconds(
    name: &'static str,
) -> impl FnOnce(f64) -> Result<f64, ErrorDetail> + 'static {
    move |value| {
        if value.is_finite() && value >= 0.0 {
            return Ok(value);
        }
        Err(ErrorDetail::value(format!(
            "{name} must be a finite number >= 0, got: {}",
            float_repr(value)
        )))
    }
}

/// [`seconds`] for a limit that can be left unset.
pub(super) fn optional_limit(
    name: &'static str,
) -> impl FnOnce(Option<f64>) -> Result<Option<f64>, ErrorDetail> + 'static {
    move |value| value.map(seconds(name)).transpose()
}

/// A check for a whole number that has a floor, worded by the caller:
/// `<name> must be <rule>, got: <value>`.
pub(super) fn at_least(
    min: i64,
    rule: &'static str,
) -> impl FnOnce(i64) -> Result<i64, ErrorDetail> + 'static {
    in_range(min, i64::MAX, rule)
}

/// [`at_least`] with a ceiling too.
pub(super) fn in_range(
    min: i64,
    max: i64,
    rule: &'static str,
) -> impl FnOnce(i64) -> Result<i64, ErrorDetail> + 'static {
    move |value| {
        if (min..=max).contains(&value) {
            return Ok(value);
        }
        Err(ErrorDetail::value(format!("{rule}, got: {value}")))
    }
}
