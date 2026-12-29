// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Escape stripping, action tags and display cleanup.

use std::collections::HashSet;
use std::sync::LazyLock;

use regex::Regex;

use super::pytext::{is_py_digit, is_py_space, py_strip, static_regex};

// The escape grammar `strip_ansi` removes, in named parts so the chunk-carry
// check is built from the same pieces:
//   CSI: ESC "[" <parameters 0x30-0x3F>* <intermediates 0x20-0x2F>* <final 0x40-0x7E>
//   Fe:  ESC <one byte 0x40-0x5F>
const ESC: &str = "\x1b";
const CSI_INTRODUCER: &str = r"\[";
const CSI_PARAMETER_BYTES: &str = r"[0-?]*";
const CSI_INTERMEDIATE_BYTES: &str = r"[ -/]*";
const CSI_FINAL_BYTE: &str = r"[@-~]";
const FE_FINAL_BYTE: &str = r"[@-_]";

fn csi_prefix() -> String {
    [CSI_INTRODUCER, CSI_PARAMETER_BYTES, CSI_INTERMEDIATE_BYTES].concat()
}

static ANSI_ESCAPE: LazyLock<Regex> = LazyLock::new(|| {
    let prefix = csi_prefix();
    static_regex(&format!(
        "{ESC}(?:{prefix}{CSI_FINAL_BYTE}|{FE_FINAL_BYTE})"
    ))
});
/// A proper prefix of something [`ANSI_ESCAPE`] strips, matched whole.
static INCOMPLETE_ESCAPE: LazyLock<Regex> =
    LazyLock::new(|| static_regex(&format!(r"\A{ESC}(?:{})?\z", csi_prefix())));
static ACTION_TAG: LazyLock<Regex> = LazyLock::new(|| static_regex(r"<([^<>\r\n]{1,80})>"));

/// The longest tail [`split_incomplete_escape`] holds back, ESC included.
pub const MAX_ESCAPE_CARRY: usize = 64;
/// Python's `extract_action_tags(max_tags=8)` default.
pub const DEFAULT_MAX_ACTION_TAGS: i64 = 8;
/// Python's `clean_screen_for_display(max_lines=30)` default.
pub const DEFAULT_MAX_SCREEN_LINES: i64 = 30;

/// Splits chunked text into `(complete, carry)`, where `carry` is an
/// unterminated trailing escape sequence of at most `max_carry` bytes.
///
/// Strip `complete` now and prepend `carry` to the next chunk. The reference
/// counts code points; the carried grammar is ASCII only, so bytes agree.
#[must_use]
pub fn split_incomplete_escape(text: &str, max_carry: usize) -> (&str, &str) {
    text.rfind(ESC)
        .and_then(|start| text.split_at_checked(start))
        .filter(|(_, tail)| tail.len() <= max_carry && INCOMPLETE_ESCAPE.is_match(tail))
        .unwrap_or((text, ""))
}

/// Matches `\d{1,3}(?:;\d{1,3})*m` at `chars[start]`, returning the index of
/// the `m`.
fn bare_sgr_end(chars: &[char], start: usize) -> Option<usize> {
    let mut group = 0;
    for (i, &c) in chars.iter().enumerate().skip(start) {
        match c {
            ';' if group > 0 => group = 0,
            'm' if group > 0 => return Some(i),
            c if is_py_digit(c) && group < 3 => group += 1,
            _ => return None,
        }
    }
    None
}

/// `re.sub` of a bare SGR fragment with lookarounds evaluated on the original
/// text: `before` sees the preceding character, `after` the following one.
fn strip_fragments(
    text: &str,
    before: impl Fn(Option<char>) -> bool,
    after: impl Fn(Option<char>) -> bool,
) -> String {
    let chars: Vec<char> = text.chars().collect();
    let mut out = String::with_capacity(text.len());
    let mut i = 0;
    while i < chars.len() {
        let previous = i.checked_sub(1).map(|p| chars[p]);
        if before(previous) {
            if let Some(end) = bare_sgr_end(&chars, i) {
                if after(chars.get(end + 1).copied()) {
                    i = end + 1;
                    continue;
                }
            }
        }
        out.push(chars[i]);
        i += 1;
    }
    out
}

/// Removes ANSI escape sequences and isolated bare SGR fragments (`1;31m`),
/// and normalizes line endings.
#[must_use]
pub fn normalize_terminal_text(text: &str) -> String {
    let cleaned = text.replace("\r\n", "\n").replace('\r', "\n");
    let cleaned = ANSI_ESCAPE.replace_all(&cleaned, "");
    // (?m)^...m(?=[A-Z<])
    let cleaned = strip_fragments(
        &cleaned,
        |p| p.is_none_or(|c| c == '\n'),
        |n| n.is_some_and(|c| c == '<' || c.is_ascii_uppercase()),
    );
    // (?:^|(?<=\s))...m(?=\x1b|\s|$)
    strip_fragments(
        &cleaned,
        |p| p.is_none_or(is_py_space),
        |n| n.is_none_or(|c| c == '\x1b' || is_py_space(c)),
    )
}

/// Removes ANSI escape codes from text.
#[must_use]
pub fn strip_ansi(text: &str) -> String {
    normalize_terminal_text(text)
}

/// Angle-bracket action tags such as `<Move>`, deduplicated without regard to
/// case, keeping first-seen casing. `max_tags` below 1 counts as 1.
#[must_use]
pub fn extract_action_tags(text: &str, max_tags: i64) -> Vec<String> {
    let max_tags = usize::try_from(max_tags.max(1)).unwrap_or(usize::MAX);
    let mut seen = HashSet::new();
    ACTION_TAG
        .captures_iter(text)
        .filter_map(|c| c.get(1).map(|m| py_strip(m.as_str())))
        .filter(|tag| !tag.is_empty() && seen.insert(tag.to_lowercase()))
        .take(max_tags)
        .map(str::to_owned)
        .collect()
}

/// Screen lines without padding lines (blank lines starting with 80 spaces),
/// at most `max_lines` of them (but never fewer than one, as in Python).
#[must_use]
pub fn clean_screen_for_display(screen: &str, max_lines: i64) -> Vec<String> {
    let max_lines = usize::try_from(max_lines.max(1)).unwrap_or(usize::MAX);
    let padding = " ".repeat(80);
    screen
        .split('\n')
        .filter(|line| !py_strip(line).is_empty() || !line.starts_with(&padding))
        .take(max_lines)
        .map(str::to_owned)
        .collect()
}

#[cfg(test)]
mod tests;
