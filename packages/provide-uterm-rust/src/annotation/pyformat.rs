// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! The subset of Python `str.format` used by description templates.

/// Which `CPython` exception `str.format` would raise.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PyFormatErrorKind {
    /// `KeyError`: unknown named field.
    Key,
    /// `IndexError`: positional field with no positional arguments.
    Index,
    /// `ValueError`: unbalanced brace.
    Value,
}

/// A failed template substitution.
#[derive(Debug, Clone, thiserror::Error)]
#[error("{message}")]
pub struct PyFormatError {
    /// The `CPython` exception class analogue.
    pub kind: PyFormatErrorKind,
    /// The `CPython` message.
    pub message: String,
}

impl PyFormatError {
    fn new(kind: PyFormatErrorKind, message: impl Into<String>) -> Self {
        Self {
            kind,
            message: message.into(),
        }
    }

    /// Whether the reference's `except (KeyError, IndexError)` swallows it.
    #[must_use]
    pub fn caught(&self) -> bool {
        self.kind != PyFormatErrorKind::Value
    }
}

/// Substitute named fields; `{{`/`}}` escape braces. Conversion, format-spec
/// and attribute/index suffixes are parsed and ignored.
pub(super) fn py_format(tmpl: &str, kwargs: &[(&str, &str)]) -> Result<String, PyFormatError> {
    let mut out = String::new();
    let mut chars = tmpl.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '{' if chars.next_if_eq(&'{').is_some() => out.push('{'),
            '}' if chars.next_if_eq(&'}').is_some() => out.push('}'),
            '{' => {
                let mut field = String::new();
                loop {
                    match chars.next() {
                        Some('}') => break,
                        Some(ch) => field.push(ch),
                        None => {
                            return Err(PyFormatError::new(
                                PyFormatErrorKind::Value,
                                "Single '{' encountered in format string",
                            ))
                        }
                    }
                }
                out.push_str(resolve_field(&field, kwargs)?);
            }
            '}' => {
                return Err(PyFormatError::new(
                    PyFormatErrorKind::Value,
                    "Single '}' encountered in format string",
                ))
            }
            other => out.push(other),
        }
    }
    Ok(out)
}

fn resolve_field<'a>(field: &str, kwargs: &[(&str, &'a str)]) -> Result<&'a str, PyFormatError> {
    let name = field.split(['!', ':']).next().unwrap_or_default();
    let arg = name.split(['.', '[']).next().unwrap_or_default();
    if arg.is_empty() || is_all_digits(arg) {
        return Err(PyFormatError::new(
            PyFormatErrorKind::Index,
            "Replacement index out of range for positional args tuple",
        ));
    }
    kwargs
        .iter()
        .find(|(k, _)| *k == arg)
        .map(|(_, v)| *v)
        .ok_or_else(|| PyFormatError::new(PyFormatErrorKind::Key, format!("'{arg}'")))
}

pub(super) fn is_all_digits(s: &str) -> bool {
    !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit())
}

#[cfg(test)]
mod tests {
    //! Port of Go `pyformat_test.go`.
    use super::*;

    fn kind(tmpl: &str) -> PyFormatErrorKind {
        py_format(tmpl, &[("match", "x")]).unwrap_err().kind
    }

    #[test]
    fn substitutes_fields_and_escapes() {
        let kw = [("match", "m"), ("event_type", "e")];
        for (tmpl, want) in [
            ("AWS key in {event_type}", "AWS key in e"),
            ("{match} in {event_type}", "m in e"),
            (
                "literal {{ and }} braces {match}",
                "literal { and } braces m",
            ),
            ("{match!r} {event_type:>4}", "m e"),
            ("{match.foo} {event_type[0]}", "m e"),
        ] {
            assert_eq!(py_format(tmpl, &kw).unwrap(), want, "{tmpl}");
        }
    }

    #[test]
    fn error_kinds() {
        assert_eq!(kind("desc with {unknown_key}"), PyFormatErrorKind::Key);
        assert_eq!(kind("{0} positional"), PyFormatErrorKind::Index);
        assert_eq!(kind("{} auto"), PyFormatErrorKind::Index);
        assert_eq!(kind("unbalanced { brace"), PyFormatErrorKind::Value);
        assert_eq!(kind("unbalanced } brace"), PyFormatErrorKind::Value);
        let err = py_format("{", &[]).unwrap_err();
        assert!(!err.caught() && !err.to_string().is_empty());
        assert!(py_format("{k}", &[]).unwrap_err().caught());
    }

    #[test]
    fn all_digits() {
        for (input, want) in [
            ("", false),
            ("0", true),
            ("42", true),
            ("4a", false),
            ("a", false),
        ] {
            assert_eq!(is_all_digits(input), want, "{input}");
        }
    }
}
