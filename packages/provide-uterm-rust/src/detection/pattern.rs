// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Python-regex compilation on the `regex` crate.

use regex::{Regex, RegexBuilder};

use super::limits::{MAX_PATTERN_BYTES, MAX_REGEX_PROGRAM_BYTES};
use super::rules::RuleSet;

/// A Python-syntax regex that cannot be compiled by a linear-time engine,
/// typically look-around or back-references.
#[derive(Debug, Clone, thiserror::Error)]
#[error("regex {pattern:?} is not RE2-compatible: {source}")]
pub struct Re2TranslateError {
    /// The offending pattern (after [`translate_py_regex`]).
    pub pattern: String,
    /// The underlying compile error.
    #[source]
    pub source: RegexFault,
}

/// Why a pattern was refused.
#[derive(Debug, Clone, thiserror::Error)]
pub enum RegexFault {
    /// Longer than [`MAX_PATTERN_BYTES`].
    #[error("pattern exceeds {MAX_PATTERN_BYTES} bytes")]
    TooLong,
    /// Rejected by the regex engine (syntax, unsupported construct, size).
    #[error(transparent)]
    Engine(#[from] regex::Error),
}

/// Rewrite Python's `\Z` anchor to `\z`; every other escape is left verbatim.
#[must_use]
pub fn translate_py_regex(pattern: &str) -> String {
    let mut out = String::with_capacity(pattern.len());
    let mut chars = pattern.chars();
    while let Some(c) = chars.next() {
        if c != '\\' {
            out.push(c);
            continue;
        }
        out.push('\\');
        match chars.next() {
            Some('Z') => out.push('z'),
            Some(next) => out.push(next),
            None => {}
        }
    }
    out
}

/// Spell the places where the `regex` crate reads Python syntax differently:
/// `\s` covers U+001C..U+001F; `\<` and `\>` are literals; `[`, `&&`, `~~`
/// and `--` inside a class are literals; a `{` that opens no repetition is a
/// literal and `{,n}` means `{0,n}`.
fn to_regex_dialect(pattern: &str) -> String {
    let chars: Vec<char> = pattern.chars().collect();
    let mut out = String::with_capacity(pattern.len());
    let mut in_class = false;
    let mut i = 0;
    while i < chars.len() {
        let c = chars[i];
        let next = chars.get(i + 1).copied();
        i += 1;
        match c {
            '\\' => {
                let Some(esc) = next else {
                    out.push('\\');
                    continue;
                };
                i += 1;
                match esc {
                    's' if in_class => out.push_str(r"\s\x1C-\x1F"),
                    's' => out.push_str(r"[\s\x1C-\x1F]"),
                    'S' => out.push_str(r"[^\s\x1C-\x1F]"),
                    '<' | '>' => out.push(esc),
                    _ => {
                        out.push('\\');
                        out.push(esc);
                        // Keep the braces of \p{..}, \x{..} and \u{..} intact.
                        if matches!(esc, 'p' | 'P' | 'x' | 'u' | 'U') && chars.get(i) == Some(&'{')
                        {
                            while i < chars.len() {
                                out.push(chars[i]);
                                i += 1;
                                if chars[i - 1] == '}' {
                                    break;
                                }
                            }
                        }
                    }
                }
            }
            '[' if !in_class => {
                in_class = true;
                out.push('[');
                if chars.get(i) == Some(&'^') {
                    out.push('^');
                    i += 1;
                }
                // A leading ']' is a literal member.
                if chars.get(i) == Some(&']') {
                    out.push_str(r"\]");
                    i += 1;
                }
            }
            '[' => out.push_str(r"\["),
            ']' if in_class => {
                in_class = false;
                out.push(']');
            }
            '&' | '~' if in_class => {
                out.push('\\');
                out.push(c);
            }
            '-' if in_class && next == Some('-') => {
                out.push_str(r"-\-");
                i += 1;
            }
            '{' if !in_class => match repetition(&chars[i..]) {
                Some((spelled, used)) => {
                    out.push_str(&spelled);
                    i += used;
                }
                None => out.push_str(r"\{"),
            },
            _ => out.push(c),
        }
    }
    out
}

/// Longest `m,n}` tail considered a repetition.
const MAX_REPETITION_CHARS: usize = 24;

/// Parse `m}`, `m,}`, `m,n}` or `,n}` after a `{`.
fn repetition(rest: &[char]) -> Option<(String, usize)> {
    let end = rest
        .iter()
        .take(MAX_REPETITION_CHARS)
        .position(|&c| c == '}')?;
    let body: String = rest[..end].iter().collect();
    let digits = |s: &str| s.bytes().all(|b| b.is_ascii_digit());
    let (low, high) = match body.split_once(',') {
        Some((low, high)) => (low, Some(high)),
        None => (body.as_str(), None),
    };
    let valid = match high {
        None => !low.is_empty() && digits(low),
        Some(high) => digits(low) && digits(high) && !(low.is_empty() && high.is_empty()),
    };
    if !valid {
        return None;
    }
    let low = if low.is_empty() { "0" } else { low };
    let spelled = match high {
        None => format!("{{{low}}}"),
        Some(high) => format!("{{{low},{high}}}"),
    };
    Some((spelled, end + 1))
}

/// Compile a Python-syntax regex with the given inline flags (`"m"`, `"mi"`).
///
/// # Errors
/// [`Re2TranslateError`] when the pattern is too long or does not compile.
pub fn compile_py_regex(pattern: &str, flags: &str) -> Result<Regex, Re2TranslateError> {
    if pattern.len() > MAX_PATTERN_BYTES {
        return Err(Re2TranslateError {
            pattern: pattern.chars().take(64).collect(),
            source: RegexFault::TooLong,
        });
    }
    let translated = translate_py_regex(pattern);
    let mut source = to_regex_dialect(&translated);
    if !flags.is_empty() {
        source = format!("(?{flags}){source}");
    }
    RegexBuilder::new(&source)
        .size_limit(MAX_REGEX_PROGRAM_BYTES)
        .build()
        .map_err(|e| Re2TranslateError {
            pattern: translated,
            source: e.into(),
        })
}

/// One entry per regex of `rs` (match, negative match, `kv_extract`) that does
/// not compile; empty when the ruleset is fully compatible.
#[must_use]
pub fn check_ruleset_re2(rs: &RuleSet) -> Vec<String> {
    let mut bad = Vec::new();
    for prompt in &rs.prompts {
        let mut check = |role: &str, pattern: &str, flags: &str| {
            if let Err(e) = compile_py_regex(pattern, flags) {
                bad.push(format!("prompt {:?} {role}: {e}", prompt.id));
            }
        };
        if let Some(regex) = prompt.match_.to_regex() {
            check("match", &regex, "m");
        }
        if let Some(regex) = prompt
            .negative_match
            .as_ref()
            .and_then(super::rules::RegexRule::to_regex)
        {
            check("negative_match", &regex, "mi");
        }
        for kv in &prompt.kv_extract {
            check(&format!("kv_extract[{}]", kv.field), &kv.regex, "mi");
        }
    }
    bad
}

/// Python's `re.escape`, byte-identical.
#[must_use]
pub fn py_regex_escape(s: &str) -> String {
    const SPECIAL: &str = "()[]{}?*+-|^$\\.&~# \t\n\r\u{b}\u{c}";
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        if SPECIAL.contains(c) {
            out.push('\\');
        }
        out.push(c);
    }
    out
}
