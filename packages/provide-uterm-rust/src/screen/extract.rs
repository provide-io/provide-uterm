// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Menu, numbered-list and key/value scraping.
//!
//! The default patterns need Python's lookahead and `\s`, so they are
//! implemented as linear scans that follow Python's backtracking order. Custom
//! patterns are compiled with `fancy-regex`, which supports look-around and
//! back-references; `$` in them matches only at the very end of the text. A
//! pattern that fails to compile yields nothing (as `re.error` does in Python),
//! and a match without the needed group is skipped (Python would raise).
//!
//! Input, pattern size and backtracking are bounded; exceeding a bound is an
//! [`ExtractError`].

use fancy_regex::{Captures, Regex, RegexBuilder};

use super::pytext::{is_py_digit, is_py_space, py_split_lines, py_strip};

/// Largest screen text the extractors accept, in bytes.
pub const MAX_SCRAPE_INPUT_BYTES: usize = 256 * 1024;
/// Largest custom pattern, in bytes.
pub const MAX_PATTERN_BYTES: usize = 1024;
/// Most key/value patterns in one call.
pub const MAX_KEY_VALUE_PATTERNS: usize = 256;
/// Backtracking steps one search of a custom pattern may take.
pub const BACKTRACK_LIMIT: usize = 100_000;
/// Compiled-size limit of a custom pattern's linear-time parts.
const COMPILED_SIZE_LIMIT: usize = 1 << 20;

/// A bound the extractors enforce was exceeded.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ExtractError {
    /// The screen text is longer than [`MAX_SCRAPE_INPUT_BYTES`].
    #[error("screen text of {0} bytes exceeds {MAX_SCRAPE_INPUT_BYTES}")]
    InputTooLarge(usize),
    /// A pattern is longer than [`MAX_PATTERN_BYTES`].
    #[error("pattern of {0} bytes exceeds {MAX_PATTERN_BYTES}")]
    PatternTooLarge(usize),
    /// More than [`MAX_KEY_VALUE_PATTERNS`] patterns were given.
    #[error("{0} patterns exceed {MAX_KEY_VALUE_PATTERNS}")]
    TooManyPatterns(usize),
    /// A custom pattern exceeded its matching budget on this input.
    #[error("pattern could not be matched: {0}")]
    MatchLimit(String),
}

fn check_input(screen: &str) -> Result<(), ExtractError> {
    if screen.len() > MAX_SCRAPE_INPUT_BYTES {
        return Err(ExtractError::InputTooLarge(screen.len()));
    }
    Ok(())
}

/// Builds a pattern with the matching and size limits.
fn build(pattern: &str) -> Option<Regex> {
    RegexBuilder::new(pattern)
        .backtrack_limit(BACKTRACK_LIMIT)
        .delegate_size_limit(COMPILED_SIZE_LIMIT)
        .delegate_dfa_size_limit(COMPILED_SIZE_LIMIT)
        .build()
        .ok()
}

/// Compiles a caller's pattern; `None` if it is not a valid pattern.
fn compile(pattern: &str) -> Result<Option<Regex>, ExtractError> {
    if pattern.len() > MAX_PATTERN_BYTES {
        return Err(ExtractError::PatternTooLarge(pattern.len()));
    }
    Ok(build(pattern))
}

fn compile_ignoring_case(pattern: &str) -> Option<Regex> {
    build(&format!("(?i){pattern}"))
}

#[allow(clippy::needless_pass_by_value)] // Reason: `map_err` hands the error over by value.
fn match_limit(err: fancy_regex::Error) -> ExtractError {
    ExtractError::MatchLimit(err.to_string())
}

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

fn group<'t>(captures: &Captures<'t, str>, index: usize) -> &'t str {
    captures.get(index).map_or("", |m| m.as_str())
}

/// The (first, stripped second) groups of a two-group match, if the second is
/// non-empty.
fn pair(captures: &Captures<'_, str>) -> Option<(String, String)> {
    let description = py_strip(group(captures, 2));
    (!description.is_empty()).then(|| (group(captures, 1).to_owned(), description.to_owned()))
}

/// Extracts menu options. `None` selects the Python default pattern
/// `[<\[\(]([A-Z0-9])[>\]\)]\s+([^<\[\(\n]+?)(?=\s*[<\[\(]|$)`.
///
/// # Errors
///
/// [`ExtractError`] if a bound is exceeded.
pub fn extract_menu_options(
    screen: &str,
    pattern: Option<&str>,
) -> Result<Vec<MenuOption>, ExtractError> {
    check_input(screen)?;
    let Some(pattern) = pattern else {
        return Ok(default_menu_options(screen));
    };
    let Some(re) = compile(pattern)? else {
        return Ok(Vec::new());
    };
    let mut options = Vec::new();
    for captures in re.captures_iter(screen) {
        if let Some((key, description)) = pair(&captures.map_err(match_limit)?) {
            options.push(MenuOption { key, description });
        }
    }
    Ok(options)
}

fn is_opener(c: char) -> bool {
    matches!(c, '<' | '[' | '(')
}

/// The screen as characters, with the index of the next non-space at or after
/// each position, so that the scan stays linear.
struct Scan {
    chars: Vec<char>,
    next_non_space: Vec<usize>,
}

impl Scan {
    fn new(screen: &str) -> Self {
        let chars: Vec<char> = screen.chars().collect();
        let mut next = chars.len();
        let mut next_non_space = vec![next; chars.len() + 1];
        for (i, (&c, slot)) in chars.iter().zip(&mut next_non_space).enumerate().rev() {
            if !is_py_space(c) {
                next = i;
            }
            *slot = next;
        }
        Self {
            chars,
            next_non_space,
        }
    }

    /// First position at or after `from` that is not white space.
    fn skip_spaces(&self, from: usize) -> usize {
        self.next_non_space
            .get(from)
            .copied()
            .unwrap_or(self.chars.len())
    }

    fn get(&self, i: usize) -> Option<char> {
        self.chars.get(i).copied()
    }

    /// Whether the description class `[^<\[\(\n]` admits the character at `i`.
    fn describes(&self, i: usize) -> bool {
        self.get(i).is_some_and(|c| !is_opener(c) && c != '\n')
    }

    /// `(?=\s*[<\[\(]|$)` at `p`.
    fn lookahead(&self, p: usize) -> bool {
        let len = self.chars.len();
        self.get(self.skip_spaces(p)).is_some_and(is_opener)
            // Non-multiline `$`: the end, or just before a final newline.
            || p == len
            || (p + 1 == len && self.get(p) == Some('\n'))
    }

    /// The description span matching at `after_closer`: maximal whitespace
    /// first, then a lazily growing description.
    fn description_span(&self, after_closer: usize) -> Option<(usize, usize)> {
        let whitespace_end = self.skip_spaces(after_closer);
        // At least one whitespace character must be consumed.
        if whitespace_end == after_closer {
            return None;
        }
        let mut end = whitespace_end;
        while self.describes(end) {
            end += 1;
            if self.lookahead(end) {
                return Some((whitespace_end, end));
            }
        }
        // Backtrack into the whitespace. Ends beyond it were all just tried,
        // and every end within it sees the same following character.
        (after_closer + 1..whitespace_end)
            .rev()
            .find(|&start| self.describes(start) && self.lookahead(start + 1))
            .map(|start| (start, start + 1))
    }

    /// The key of a `<K>`-style marker starting at `i`.
    fn key_at(&self, i: usize) -> Option<char> {
        let key = self.get(i + 1)?;
        let marker = self.get(i).is_some_and(is_opener)
            && (key.is_ascii_uppercase() || key.is_ascii_digit())
            && matches!(self.get(i + 2), Some('>' | ']' | ')'));
        marker.then_some(key)
    }
}

fn default_menu_options(screen: &str) -> Vec<MenuOption> {
    let scan = Scan::new(screen);
    let mut options = Vec::new();
    let mut i = 0;
    while i < scan.chars.len() {
        let found = scan
            .key_at(i)
            .and_then(|key| Some((key, scan.description_span(i + 3)?)));
        let Some((key, (start, end))) = found else {
            i += 1;
            continue;
        };
        let raw: String = scan.chars.iter().take(end).skip(start).collect();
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
    let number = rest.get(..rest.len().checked_sub(after_number.len())?)?;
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
    (last > 0)
        .then(|| tail.get(last..))
        .flatten()
        .map(|raw| (number, raw))
}

/// Extracts numbered lists, one match per line. `None` selects the Python
/// default pattern `^\s*(\d+)[\.\)]\s+(.+)$`.
///
/// # Errors
///
/// [`ExtractError`] if a bound is exceeded.
pub fn extract_numbered_list(
    screen: &str,
    pattern: Option<&str>,
) -> Result<Vec<NumberedItem>, ExtractError> {
    check_input(screen)?;
    let lines = py_split_lines(screen).into_iter();
    let item = |number: String, description: String| NumberedItem {
        number,
        description,
    };
    let Some(pattern) = pattern else {
        return Ok(lines
            .filter_map(match_numbered_line)
            .filter_map(|(number, raw)| {
                let description = py_strip(raw);
                (!description.is_empty()).then(|| item(number.to_owned(), description.to_owned()))
            })
            .collect());
    };
    let Some(re) = compile(pattern)? else {
        return Ok(Vec::new());
    };
    let mut items = Vec::new();
    for line in lines {
        let captures = re.captures(line).map_err(match_limit)?;
        if let Some((number, description)) = captures.as_ref().and_then(pair) {
            items.push(item(number, description));
        }
    }
    Ok(items)
}

/// Searches `screen` case-insensitively for each (field, one-group pattern),
/// returning the captured values of those that match, in the order the fields
/// are given. A repeated field keeps its first position and takes its last
/// value, as a Python `dict` would.
///
/// # Errors
///
/// [`ExtractError`] if a bound is exceeded.
pub fn extract_key_value_pairs(
    screen: &str,
    patterns: &[(&str, &str)],
) -> Result<Vec<(String, String)>, ExtractError> {
    check_input(screen)?;
    if patterns.len() > MAX_KEY_VALUE_PATTERNS {
        return Err(ExtractError::TooManyPatterns(patterns.len()));
    }
    let mut data: Vec<(String, String)> = Vec::new();
    for &(field, pattern) in patterns {
        if pattern.len() > MAX_PATTERN_BYTES {
            return Err(ExtractError::PatternTooLarge(pattern.len()));
        }
        // The flag prefix is ours, so it does not count against the caller.
        let Some(re) = compile_ignoring_case(pattern) else {
            continue;
        };
        if re.captures_len() < 2 {
            continue;
        }
        let Some(captures) = re.captures(screen).map_err(match_limit)? else {
            continue;
        };
        let value = group(&captures, 1).to_owned();
        match data.iter_mut().find(|(name, _)| name == field) {
            Some(entry) => entry.1 = value,
            None => data.push((field.to_owned(), value)),
        }
    }
    Ok(data)
}

#[cfg(test)]
mod tests;
