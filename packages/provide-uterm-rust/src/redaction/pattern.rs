// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! `CPython` `re` semantics on top of `fancy-regex`.
//!
//! The differences that change what gets redacted are closed here:
//!
//! - `\w`, `\b`, `\s`: Python's word class is `str.isalnum()` plus `_` (no
//!   combining marks or other connector punctuation) and its whitespace also
//!   has U+001C..U+001F. Matching runs over a same-length *shadow* of the text
//!   in which the disagreeing characters are swapped for ones both engines
//!   classify as Python does; replacements are spliced into the original.
//! - `(?i)`: Python also folds U+0130 and U+0131 to `i`.
//! - `$` outside `(?m)` also matches before a final newline; `\Z` is the end.

use std::borrow::Cow;
use std::sync::LazyLock;

use fancy_regex::{Regex, RegexBuilder};

use super::{RedactionError, MAX_PATTERN_BYTES};

/// Ceiling on backtracking steps for patterns that need the backtracking
/// engine (look-around, back-references). Well above what a bounded pattern
/// needs on a multi-megabyte screen.
const BACKTRACK_LIMIT: usize = 100_000_000;

static RUST_WORD: LazyLock<Option<regex::Regex>> =
    LazyLock::new(|| regex::Regex::new(r"\A\w\z").ok());
static PYTHON_ALNUM: LazyLock<Option<regex::Regex>> =
    LazyLock::new(|| regex::Regex::new(r"\A[\p{L}\p{N}]\z").ok());

/// A compiled pattern that matches as `CPython`'s `re` would.
#[derive(Debug)]
pub struct PyPattern {
    regex: Regex,
    needs_shadow: bool,
}

impl PyPattern {
    /// Compile a Python-dialect pattern.
    ///
    /// # Errors
    /// [`RedactionError::Pattern`] when it does not compile.
    pub fn new(pattern: &str) -> Result<Self, RedactionError> {
        Self::compile(pattern, BACKTRACK_LIMIT, true)
    }

    pub(super) fn compile(
        pattern: &str,
        limit: usize,
        optimize: bool,
    ) -> Result<Self, RedactionError> {
        if pattern.len() > MAX_PATTERN_BYTES {
            return Err(RedactionError::PatternTooLong);
        }
        let regex = RegexBuilder::new(&translate(pattern))
            .optimize(optimize)
            .backtrack_limit(limit)
            .build()
            .map_err(Box::new)?;
        let classes = [r"\b", r"\B", r"\w", r"\W", r"\s", r"\S"];
        Ok(Self {
            regex,
            needs_shadow: pattern.is_ascii() && classes.iter().any(|c| pattern.contains(c)),
        })
    }

    /// First match at or after byte `pos` of a haystack.
    pub(super) fn find_from(
        &self,
        haystack: &str,
        pos: usize,
    ) -> Result<Option<(usize, usize)>, Box<fancy_regex::Error>> {
        Ok(self
            .regex
            .find_from_pos(haystack, pos)
            .map_err(Box::new)?
            .map(|m| (m.start(), m.end())))
    }

    /// The first matched text in `text` (`re.search(...).group(0)`), or `None`
    /// when there is no match or the engine gives up.
    #[must_use]
    pub fn find<'t>(&self, text: &'t str) -> Option<&'t str> {
        let haystack = if self.needs_shadow {
            shadow(text)
        } else {
            Cow::Borrowed(text)
        };
        let (start, end) = self.find_from(&haystack, 0).ok().flatten()?;
        text.get(start..end)
    }

    /// `re.sub` with a literal replacement. If the engine gives up, everything
    /// not yet examined is replaced rather than let through.
    #[must_use]
    pub fn replace_all(&self, text: &str, replacement: &str) -> String {
        substitute(&[(self, replacement)], text)
    }
}

/// The text to match against: same byte offsets as `text`.
fn shadow(text: &str) -> Cow<'_, str> {
    if text.chars().all(|c| stand_in(c).is_none()) {
        return Cow::Borrowed(text);
    }
    Cow::Owned(text.chars().map(|c| stand_in(c).unwrap_or(c)).collect())
}

/// `text[from..to]`, both being match boundaries of a same-length haystack.
fn span(text: &str, from: usize, to: usize) -> &str {
    text.get(from..to).unwrap_or_default()
}

/// One left-to-right pass of the alternation of `rules`: the earliest match
/// wins, ties going to the rule listed first, as in Python's `(a)|(b)`.
pub(super) fn substitute(rules: &[(&PyPattern, &str)], text: &str) -> String {
    let shadowed = rules
        .iter()
        .any(|(p, _)| p.needs_shadow)
        .then(|| shadow(text));
    // Per rule: `None` = not searched, `Some(None)` = no further match.
    let mut next: Vec<Option<Option<(usize, usize)>>> = vec![None; rules.len()];
    let mut out = String::with_capacity(text.len());
    let (mut copied, mut pos) = (0, 0);
    while pos <= text.len() {
        let mut best: Option<(usize, usize, usize)> = None;
        for (i, (pattern, replacement)) in rules.iter().enumerate() {
            let stale = match next[i] {
                None => true,
                Some(found) => found.is_some_and(|(start, _)| start < pos),
            };
            if stale {
                let haystack = match &shadowed {
                    Some(shadowed) if pattern.needs_shadow => shadowed,
                    _ => text,
                };
                let Ok(found) = pattern.find_from(haystack, pos) else {
                    // Fail closed: an unexamined tail is an unredacted one.
                    out.push_str(span(text, copied, pos));
                    out.push_str(replacement);
                    return out;
                };
                next[i] = Some(found);
            }
            if let Some(Some((start, end))) = next[i] {
                if best.is_none_or(|(b, _, _)| start < b) {
                    best = Some((start, end, i));
                }
            }
        }
        let Some((start, end, rule)) = best else {
            break;
        };
        out.push_str(span(text, copied, start));
        out.push_str(rules[rule].1);
        copied = end;
        pos = end;
        if end == start {
            // An empty match: step one character so the search moves on.
            match span(text, end, text.len()).chars().next() {
                Some(c) => pos = end + c.len_utf8(),
                None => break,
            }
        }
    }
    out.push_str(span(text, copied, text.len()));
    out
}

/// The same-UTF-8-length substitute for a character the two engines classify
/// differently, or `None` when they agree.
fn stand_in(c: char) -> Option<char> {
    if ('\x1c'..='\x1f').contains(&c) {
        return Some('\x0b');
    }
    if c.is_ascii() {
        return None;
    }
    let mut buf = [0u8; 4];
    let s: &str = c.encode_utf8(&mut buf);
    let rust = RUST_WORD.as_ref()?.is_match(s);
    let python = PYTHON_ALNUM.as_ref()?.is_match(s);
    if rust == python {
        return None;
    }
    let index = c.len_utf8() - 2;
    Some(if python {
        ['é', '中', '𠀀'][index]
    } else {
        ['«', '→', '😀'][index]
    })
}

/// Rewrite the constructs whose meaning differs between Python and Rust.
fn translate(pattern: &str) -> String {
    let flags = |letter: char| {
        pattern.split("(?").skip(1).any(|group| {
            group
                .chars()
                .take_while(char::is_ascii_alphabetic)
                .any(|c| c == letter)
        })
    };
    let (ignore_case, multiline) = (flags('i'), flags('m'));
    let mut out = String::with_capacity(pattern.len());
    let mut chars = pattern.chars().peekable();
    let (mut in_class, mut in_flags) = (false, false);
    while let Some(c) = chars.next() {
        match c {
            '\\' => match chars.next() {
                Some('Z') => out.push_str(r"\z"),
                Some(next) => out.extend(['\\', next]),
                None => out.push('\\'),
            },
            '[' if !in_class => {
                in_class = true;
                out.push(c);
                // A leading `^` and `]` belong to the class.
                if let Some(caret) = chars.next_if_eq(&'^') {
                    out.push(caret);
                }
                if chars.next_if_eq(&']').is_some() {
                    out.push_str(r"\]");
                }
            }
            '[' => out.push_str(r"\["),
            ']' if in_class => {
                in_class = false;
                out.push(c);
            }
            'A' if in_class && ignore_case && chars.peek() == Some(&'-') => {
                let rest: String = chars.clone().take(2).collect();
                if rest == "-Z" {
                    out.push_str("İı");
                }
                out.push(c);
            }
            '$' if !in_class && !multiline => out.push_str(r"(?=\n?\z)"),
            '(' if !in_class && chars.peek() == Some(&'?') => {
                in_flags = true;
                out.push(c);
            }
            ':' | ')' | '=' | '!' | '<' if in_flags => {
                in_flags = false;
                out.push(c);
            }
            'i' | 'I' if ignore_case && !in_class && !in_flags => out.push_str("[iİı]"),
            _ => out.push(c),
        }
    }
    out
}
