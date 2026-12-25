// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! `CPython` `str` predicates.

/// Python `str.isspace`: Unicode whitespace plus the information separators.
pub(crate) fn is_py_space(c: char) -> bool {
    c.is_whitespace() || ('\x1c'..='\x1f').contains(&c)
}

/// `str.strip()`.
pub(crate) fn strip(text: &str) -> &str {
    text.trim_matches(is_py_space)
}

/// `str.split(None, 1)`: the first word, and what follows the space after it,
/// trailing space included. Both are empty where Python's list is short.
pub(crate) fn split_word(text: &str) -> (&str, &str) {
    let text = text.trim_start_matches(is_py_space);
    text.split_once(is_py_space)
        .map_or((text, ""), |(word, rest)| {
            (word, rest.trim_start_matches(is_py_space))
        })
}

/// `str.split()`.
pub(crate) fn words(text: &str) -> impl Iterator<Item = &str> {
    text.split(is_py_space).filter(|word| !word.is_empty())
}
