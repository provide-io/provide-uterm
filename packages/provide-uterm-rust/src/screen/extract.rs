// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Menu, numbered-list and key/value scraping.
//!
//! The default patterns need Python's lookahead and `\s`, so they are
//! implemented as scans that follow Python's backtracking order. Custom
//! patterns are compiled with `fancy-regex`, which supports look-around and
//! back-references; `$` in them matches only at the very end of the text. A
//! pattern that fails to compile or to run yields what was found so far, and
//! a match without the needed group is skipped (Python would raise).

use std::collections::BTreeMap;

use fancy_regex::{Captures, Regex};

use super::pytext::{is_py_digit, is_py_space, py_split_lines, py_strip};

/// A (key, description) pair from a menu screen.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MenuOption {
    /// The selection key.
    pub key: String,
    /// The text of the option.
    pub description: String,
}

/// A (number, description) pair from a numbered list.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NumberedItem {
    /// The number as written.
    pub number: String,
    /// The text of the item.
    pub description: String,
}

fn group<'t>(captures: &Captures<'t>, index: usize) -> &'t str {
    captures.get(index).map_or("", |m| m.as_str())
}

/// The (first, stripped second) groups of a two-group match, if the second is
/// non-empty.
fn pair(captures: &Captures<'_>) -> Option<(String, String)> {
    let description = py_strip(group(captures, 2));
    (!description.is_empty()).then(|| (group(captures, 1).to_owned(), description.to_owned()))
}

/// Extracts menu options. `None` selects the Python default pattern
/// `[<\[\(]([A-Z0-9])[>\]\)]\s+([^<\[\(\n]+?)(?=\s*[<\[\(]|$)`.
pub fn extract_menu_options(screen: &str, pattern: Option<&str>) -> Vec<MenuOption> {
    let Some(pattern) = pattern else {
        return default_menu_options(screen);
    };
    let Ok(re) = Regex::new(pattern) else {
        return Vec::new();
    };
    re.captures_iter(screen)
        .map_while(Result::ok)
        .filter_map(|c| pair(&c))
        .map(|(key, description)| MenuOption { key, description })
        .collect()
}

fn is_opener(c: char) -> bool {
    matches!(c, '<' | '[' | '(')
}

fn skip_spaces(chars: &[char], mut from: usize) -> usize {
    while chars.get(from).is_some_and(|&c| is_py_space(c)) {
        from += 1;
    }
    from
}

/// `(?=\s*[<\[\(]|$)` at `p`.
fn menu_lookahead(chars: &[char], p: usize) -> bool {
    let q = skip_spaces(chars, p);
    chars.get(q).is_some_and(|&c| is_opener(c))
        // Non-multiline `$`: the end, or just before a final newline.
        || p == chars.len()
        || (p + 1 == chars.len() && chars[p] == '\n')
}

/// The description span matching at `after_closer`: maximal whitespace first,
/// then a lazily growing description.
fn description_span(chars: &[char], after_closer: usize) -> Option<(usize, usize)> {
    let whitespace_end = skip_spaces(chars, after_closer);
    // At least one whitespace character must be consumed.
    for start in ((after_closer + 1)..=whitespace_end).rev() {
        for end in (start + 1)..=chars.len() {
            if matches!(chars[end - 1], '<' | '[' | '(' | '\n') {
                break;
            }
            if menu_lookahead(chars, end) {
                return Some((start, end));
            }
        }
    }
    None
}

fn default_menu_options(screen: &str) -> Vec<MenuOption> {
    let chars: Vec<char> = screen.chars().collect();
    let mut options = Vec::new();
    let mut i = 0;
    while i < chars.len() {
        let key = match chars.get(i..i + 3) {
            Some(&[open, key, '>' | ']' | ')'])
                if is_opener(open) && (key.is_ascii_uppercase() || key.is_ascii_digit()) =>
            {
                key
            }
            _ => {
                i += 1;
                continue;
            }
        };
        let Some((start, end)) = description_span(&chars, i + 3) else {
            i += 1;
            continue;
        };
        let raw: String = chars[start..end].iter().collect();
        let description = py_strip(&raw);
        if !description.is_empty() {
            options.push(MenuOption {
                key: key.to_string(),
                description: description.to_owned(),
            });
        }
        i = end;
    }
    options
}

/// `re.search` of `^\s*(\d+)[\.\)]\s+(.+)$` on one line: (number, raw text).
fn match_numbered_line(line: &str) -> Option<(&str, &str)> {
    let rest = line.trim_start_matches(is_py_space);
    let after_number = rest.trim_start_matches(is_py_digit);
    let number = &rest[..rest.len() - after_number.len()];
    if number.is_empty() {
        return None;
    }
    let tail = after_number.strip_prefix(['.', ')'])?;
    let text = tail.trim_start_matches(is_py_space);
    if text.len() == tail.len() {
        return None; // \s+ needs at least one whitespace character
    }
    if !text.is_empty() {
        return Some((number, text));
    }
    // All whitespace: \s+ gives one character back to (.+), if it has two.
    let (last, _) = tail.char_indices().next_back()?;
    (last > 0).then(|| (number, &tail[last..]))
}

/// Extracts numbered lists, one match per line. `None` selects the Python
/// default pattern `^\s*(\d+)[\.\)]\s+(.+)$`.
pub fn extract_numbered_list(screen: &str, pattern: Option<&str>) -> Vec<NumberedItem> {
    let lines = py_split_lines(screen).into_iter();
    let item = |number: String, description: String| NumberedItem {
        number,
        description,
    };
    let Some(pattern) = pattern else {
        return lines
            .filter_map(match_numbered_line)
            .filter_map(|(number, raw)| {
                let description = py_strip(raw);
                (!description.is_empty()).then(|| item(number.to_owned(), description.to_owned()))
            })
            .collect();
    };
    let Ok(re) = Regex::new(pattern) else {
        return Vec::new();
    };
    lines
        .map_while(|line| re.captures(line).ok())
        .flatten()
        .filter_map(|c| pair(&c))
        .map(|(number, description)| item(number, description))
        .collect()
}

/// Searches `screen` case-insensitively for each (field, one-group pattern),
/// returning the captured values of those that match.
pub fn extract_key_value_pairs(
    screen: &str,
    patterns: &[(&str, &str)],
) -> BTreeMap<String, String> {
    patterns
        .iter()
        .filter_map(|&(field, pattern)| {
            let re = Regex::new(&format!("(?i){pattern}")).ok()?;
            let captures = re.captures(screen).ok()??;
            if re.captures_len() < 2 {
                return None;
            }
            Some((field.to_owned(), group(&captures, 1).to_owned()))
        })
        .collect()
}

#[cfg(test)]
mod tests;
