// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! What is wrong with a config, and where.

use std::fmt;
use std::path::PathBuf;

use thiserror::Error;

/// The kind of a refusal, by Pydantic's name for it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum ErrorKind {
    /// A required setting is not there.
    Missing,
    /// A setting nobody defined.
    ExtraForbidden,
    /// Not one of the choices.
    LiteralError,
    /// Not text.
    StringType,
    /// Not a boolean.
    BoolType,
    /// Text or a number that is not one of the spellings of a boolean.
    BoolParsing,
    /// Not a whole number.
    IntType,
    /// Text that is not a whole number.
    IntParsing,
    /// A whole number out of range of any integer setting.
    IntParsingSize,
    /// A number with a fraction where a whole one is needed.
    IntFromFloat,
    /// Infinity or NaN where a whole number is needed.
    FiniteNumber,
    /// Below the smallest value the setting takes.
    GreaterThanEqual,
    /// Above the largest value the setting takes.
    LessThanEqual,
    /// Not a number.
    FloatType,
    /// Text that is not a number.
    FloatParsing,
    /// Not a list.
    ListType,
    /// Not a table.
    DictType,
    /// Not a table, where a section is needed.
    ModelType,
    /// Not a path.
    PathType,
    /// Not a date and time.
    DatetimeType,
    /// Text or a number that is not a date and time.
    DatetimeParsing,
    /// Of the right type, and refused by the setting's own rule.
    ValueError,
}

impl ErrorKind {
    /// Pydantic's spelling.
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Missing => "missing",
            Self::ExtraForbidden => "extra_forbidden",
            Self::LiteralError => "literal_error",
            Self::StringType => "string_type",
            Self::BoolType => "bool_type",
            Self::BoolParsing => "bool_parsing",
            Self::IntType => "int_type",
            Self::IntParsing => "int_parsing",
            Self::IntParsingSize => "int_parsing_size",
            Self::IntFromFloat => "int_from_float",
            Self::FiniteNumber => "finite_number",
            Self::GreaterThanEqual => "greater_than_equal",
            Self::LessThanEqual => "less_than_equal",
            Self::FloatType => "float_type",
            Self::FloatParsing => "float_parsing",
            Self::ListType => "list_type",
            Self::DictType => "dict_type",
            Self::ModelType => "model_type",
            Self::PathType => "path_type",
            Self::DatetimeType => "datetime_type",
            Self::DatetimeParsing => "datetime_parsing",
            Self::ValueError => "value_error",
        }
    }
}

/// One step of the path to a setting.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum Loc {
    /// A key of a table.
    Key(String),
    /// A position in a list.
    Index(usize),
}

/// One refusal.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ErrorDetail {
    /// What kind.
    pub kind: ErrorKind,
    /// The path to the setting; the table's own path for a rule about several
    /// of its settings.
    pub loc: Vec<Loc>,
    /// Pydantic's message, `Value error, ` prefix included.
    pub message: String,
}

impl ErrorDetail {
    pub(super) fn new(kind: ErrorKind, message: impl Into<String>) -> Self {
        Self {
            kind,
            loc: Vec::new(),
            message: message.into(),
        }
    }

    /// A refusal by a setting's own rule.
    pub(super) fn value(message: impl fmt::Display) -> Self {
        Self::new(ErrorKind::ValueError, format!("Value error, {message}"))
    }

    pub(super) fn under(mut self, step: Loc) -> Self {
        self.loc.insert(0, step);
        self
    }
}

impl fmt::Display for ErrorDetail {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        for (position, step) in self.loc.iter().enumerate() {
            match step {
                Loc::Key(key) if position == 0 => write!(f, "{key}")?,
                Loc::Key(key) => write!(f, ".{key}")?,
                Loc::Index(index) => write!(f, "[{index}]")?,
            }
        }
        if !self.loc.is_empty() {
            f.write_str(": ")?;
        }
        f.write_str(&self.message)
    }
}

/// Why a config was refused.
#[derive(Debug, Error)]
#[non_exhaustive]
pub enum ConfigError {
    /// Something other than a table where a section belongs.
    #[error("[{section}] must be a table (got {got})")]
    NotATable {
        /// The section.
        section: &'static str,
        /// The Python name of the type found.
        got: &'static str,
    },
    /// One or more settings were refused; the first is shown.
    #[error("{}", .0.first().map_or_else(|| "invalid config".to_owned(), ToString::to_string))]
    Invalid(Vec<ErrorDetail>),
    /// The document is not TOML. The offending line is not quoted, since it
    /// may hold a secret.
    #[error("invalid TOML{}: {message}", .line.map_or_else(String::new, |line| format!(" at line {line}")))]
    Syntax {
        /// The line, counted from 1.
        line: Option<usize>,
        /// What the parser says.
        message: String,
    },
    /// The file is larger than a config can reasonably be.
    #[error("config file is larger than {max} bytes: {}", path.display())]
    TooLarge {
        /// The file.
        path: PathBuf,
        /// The limit.
        max: u64,
    },
    /// The file could not be read.
    #[error("cannot read config file {}: {source}", path.display())]
    Read {
        /// The file.
        path: PathBuf,
        /// Why.
        source: std::io::Error,
    },
}

impl ConfigError {
    /// The refusals, first to last; empty for an error about the document
    /// itself.
    #[must_use]
    pub fn details(&self) -> &[ErrorDetail] {
        match self {
            Self::Invalid(details) => details,
            _ => &[],
        }
    }

    /// The text the reference raises: the first refusal's message without its
    /// path.
    #[must_use]
    pub fn message(&self) -> String {
        match self.details().first() {
            Some(first) => first.message.clone(),
            None => self.to_string(),
        }
    }
}
