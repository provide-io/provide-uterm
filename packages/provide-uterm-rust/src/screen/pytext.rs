// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Python `str` semantics the parsers depend on.

use std::sync::LazyLock;

use regex::Regex;

/// Compiles a pattern that is a literal in this crate.
#[allow(clippy::expect_used)] // Reason: only literal patterns, each exercised by tests.
pub(super) fn static_regex(pattern: &str) -> Regex {
    Regex::new(pattern).expect("built-in pattern compiles")
}

/// Python's `\s` / `str.isspace`: Unicode white space plus U+001C-U+001F.
pub(super) fn is_py_space(c: char) -> bool {
    c.is_whitespace() || ('\u{1c}'..='\u{1f}').contains(&c)
}

/// Python's `\d` for `str` patterns: Unicode category Nd.
pub(super) fn is_py_digit(c: char) -> bool {
    static DIGIT: LazyLock<Regex> = LazyLock::new(|| static_regex(r"^\d$"));
    c.is_ascii_digit() || (!c.is_ascii() && DIGIT.is_match(c.encode_utf8(&mut [0; 4])))
}

/// Python's `str.strip()` with no arguments.
pub(super) fn py_strip(s: &str) -> &str {
    s.trim_matches(is_py_space)
}

/// Python's `str.splitlines()`: every Python line boundary, `\r\n` counting
/// once, and no trailing empty line.
pub(super) fn py_split_lines(s: &str) -> Vec<&str> {
    let mut lines = Vec::new();
    let mut start = 0;
    let mut chars = s.char_indices().peekable();
    while let Some((i, c)) = chars.next() {
        if !matches!(
            c,
            '\n' | '\r' | '\x0b' | '\x0c' | '\x1c'..='\x1e' | '\u{85}' | '\u{2028}' | '\u{2029}'
        ) {
            continue;
        }
        lines.extend(s.get(start..i));
        start = i + c.len_utf8();
        if c == '\r' && chars.next_if(|&(_, n)| n == '\n').is_some() {
            start += 1;
        }
    }
    if start < s.len() {
        lines.extend(s.get(start..));
    }
    lines
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn split_lines() {
        let cases: [(&str, &[&str]); 11] = [
            ("", &[]),
            ("abc", &["abc"]),
            ("a\nb", &["a", "b"]),
            ("a\r\nb", &["a", "b"]),
            ("a\rb", &["a", "b"]),
            ("a\n", &["a"]),
            ("a\x0cb", &["a", "b"]),
            ("a\x0bb", &["a", "b"]),
            ("a\x1db", &["a", "b"]),
            ("a\u{85}b\u{2028}c\u{2029}d", &["a", "b", "c", "d"]),
            ("a\r", &["a"]),
        ];
        for (input, want) in cases {
            assert_eq!(py_split_lines(input), want, "{input:?}");
        }
    }

    #[test]
    fn spaces_and_digits() {
        assert!(is_py_space('\x1c') && is_py_space('\u{a0}') && !is_py_space('x'));
        assert!(is_py_digit('7') && is_py_digit('\u{661}'));
        assert!(!is_py_digit('\u{b2}') && !is_py_digit('a'));
    }
}
