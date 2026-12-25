// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Watch-pattern validation and compilation (Go `hub/patternsafety.go`).
//!
//! The `regex` crate is linear-time and, like Go's RE2, rejects the
//! look-around and back-references that Python's `re` accepts.

use std::sync::LazyLock;

use regex::{Regex, RegexBuilder};

/// Default longest watch pattern, in characters.
pub const DEFAULT_MAX_PATTERN_LENGTH: usize = 512;
/// Default number of screen characters a watch pattern is matched against.
pub const DEFAULT_MAX_MATCH_INPUT_CHARS: usize = 8192;
/// Compiled-size cap, so counted repetitions cannot balloon memory.
pub(super) const REGEX_SIZE_LIMIT: usize = 1 << 21;

/// Why a watch pattern was refused.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum PatternError {
    /// Longer than the configured maximum.
    #[error("watch pattern is too long: {length} > {max}")]
    TooLong {
        /// Pattern length in characters.
        length: usize,
        /// Configured maximum.
        max: usize,
    },
    /// A quantified group that already held a quantifier.
    #[error("unsafe watch pattern: nested quantified groups are not allowed")]
    NestedQuantifier,
    /// A quantified group containing an alternation.
    #[error("unsafe watch pattern: quantified groups containing alternation are not allowed")]
    QuantifiedAlternation,
    /// Not a valid (or not a supported) regular expression.
    #[error("invalid watch pattern regex: {0}")]
    Invalid(String),
}

/// Validates then compiles. A maximum of 0 compares as 1 (Python
/// `max(1, n)`), while the message reports the configured value.
pub(crate) fn compile_pattern(pattern: &str, max: usize) -> Result<Regex, PatternError> {
    let length = pattern.chars().count();
    if length > max.max(1) {
        return Err(PatternError::TooLong { length, max });
    }
    validate_pattern_safety(pattern)?;
    RegexBuilder::new(pattern)
        .size_limit(REGEX_SIZE_LIMIT)
        .build()
        .map_err(|e| PatternError::Invalid(e.to_string()))
}

/// Whether `pattern` is accepted as a watch filter under the default bounds.
///
/// # Errors
/// The [`PatternError`] that subscribing with it would report.
pub fn validate_watch_pattern(pattern: &str) -> Result<(), PatternError> {
    compile_pattern(pattern, DEFAULT_MAX_PATTERN_LENGTH).map(drop)
}

#[derive(Clone, Copy, Default)]
struct Group {
    quantifier: bool,
    alternation: bool,
}

#[derive(Clone, Copy, PartialEq)]
enum Previous {
    Other,
    Group,
}

/// Rejects `ReDoS` shapes by scanning the pattern text, independent of any
/// regex engine.
///
/// # Errors
/// [`PatternError::NestedQuantifier`] or
/// [`PatternError::QuantifiedAlternation`].
pub fn validate_pattern_safety(pattern: &str) -> Result<(), PatternError> {
    let chars: Vec<char> = pattern.chars().collect();
    let mut stack: Vec<Group> = Vec::new();
    let mut previous = Previous::Other;
    let mut closed = Group::default();
    let (mut escaped, mut in_class) = (false, false);
    let mut i = 0;
    while let Some(&c) = chars.get(i) {
        if escaped {
            escaped = false;
            previous = Previous::Other;
        } else if c == '\\' {
            escaped = true;
        } else if in_class {
            if c == ']' {
                in_class = false;
                previous = Previous::Other;
            }
        } else if c == '[' {
            in_class = true;
        } else if c == '(' {
            stack.push(Group::default());
            previous = Previous::Other;
            closed = Group::default();
            i = skip_group_prefix(&chars, i + 1);
            continue;
        } else if c == ')' && !stack.is_empty() {
            closed = stack.pop().unwrap_or_default();
            if let Some(parent) = stack.last_mut() {
                parent.quantifier |= closed.quantifier;
                parent.alternation |= closed.alternation;
            }
            previous = Previous::Group;
        } else if c == '|' {
            if let Some(top) = stack.last_mut() {
                top.alternation = true;
            }
            previous = Previous::Other;
        } else if c == '+' || c == '*' || (c == '{' && counted_quantifier(&chars, i)) {
            if previous == Previous::Group {
                if closed.quantifier {
                    return Err(PatternError::NestedQuantifier);
                }
                if closed.alternation {
                    return Err(PatternError::QuantifiedAlternation);
                }
            }
            if let Some(top) = stack.last_mut() {
                top.quantifier = true;
            }
            previous = Previous::Other;
            if c == '{' {
                i = find(&chars, i, '}').unwrap_or(i);
            }
        } else {
            previous = Previous::Other;
            closed = Group::default();
        }
        i += 1;
    }
    Ok(())
}

fn find(chars: &[char], from: usize, wanted: char) -> Option<usize> {
    let rest = chars.get(from..)?;
    rest.iter().position(|&c| c == wanted).map(|at| from + at)
}

/// Steps over `?:`, `?=`, `?!`, `?<=`, `?<!` or `?P<name>` after a `(`.
fn skip_group_prefix(chars: &[char], i: usize) -> usize {
    if chars.get(i) != Some(&'?') {
        return i;
    }
    let i = i + 1;
    match (chars.get(i), chars.get(i + 1)) {
        (Some('<'), Some('=' | '!')) => i + 2,
        (Some('P'), _) => find(chars, i, '>').map_or(i, |end| end + 1),
        (Some(':' | '=' | '!'), _) => i + 1,
        _ => i,
    }
}

/// Whether `chars[start]` opens `{m}`, `{m,}` or `{m,n}`.
fn counted_quantifier(chars: &[char], start: usize) -> bool {
    let Some(end) = find(chars, start + 1, '}') else {
        return false;
    };
    let body: String = chars
        .get(start + 1..end)
        .unwrap_or_default()
        .iter()
        .collect();
    let (left, right) = body.split_once(',').unwrap_or((&body, ""));
    is_digits(left) && (right.is_empty() || is_digits(right))
}

/// `CPython` `str.isdigit`: non-empty, every character of numeric type decimal
/// or digit.
fn is_digits(text: &str) -> bool {
    static DIGITS: LazyLock<Option<Regex>> = LazyLock::new(|| {
        Regex::new(concat!(
            r"^[\p{Nd}\u{b2}\u{b3}\u{b9}\u{1369}-\u{1371}\u{19da}\u{2070}\u{2074}-\u{2079}",
            r"\u{2080}-\u{2089}\u{2460}-\u{2468}\u{2474}-\u{247c}\u{2488}-\u{2490}\u{24ea}",
            r"\u{24f5}-\u{24fd}\u{24ff}\u{2776}-\u{277e}\u{2780}-\u{2788}\u{278a}-\u{2792}",
            r"\u{10a40}-\u{10a43}\u{10e60}-\u{10e68}\u{11052}-\u{1105a}\u{1f100}-\u{1f10a}]+$"
        ))
        .ok()
    });
    DIGITS.as_ref().is_some_and(|re| re.is_match(text))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejects_redos_shapes() {
        for p in [
            "(a+)+$",
            "(?:a|aa)+",
            "(a|b)+x",
            "(?=(a+))+",
            "(?:a|aa){2,}",
            "((a+))*",
            "(a|b){2}",
        ] {
            let err = validate_pattern_safety(p).unwrap_err();
            assert!(err.to_string().contains("unsafe watch pattern"), "{p}");
        }
    }

    #[test]
    fn accepts_structurally_safe() {
        for p in [
            "[abc]+",
            "hello world",
            "a+",
            "(a|b)x",
            "(ab)+",
            r"(a\|b)+",
            "(?<=foo)bar",
            "(?<!foo)bar",
            r"(?P<word>\w+)",
            "(?P<a>b)",
            "((a+)b)",
            "((a|b)c)",
            "foo|bar",
            "(?i)abc",
            "a{3}",
            "a{",
            "a{,5}",
            r"\(literal",
            "[a-z",
            "(ab){2}",
        ] {
            assert_eq!(validate_pattern_safety(p), Ok(()), "{p}");
        }
    }

    #[test]
    fn compile_bounds_and_errors() {
        let err = compile_pattern(&"a".repeat(9), 8).unwrap_err();
        assert_eq!(err.to_string(), "watch pattern is too long: 9 > 8");
        assert!(compile_pattern(r"\d+", 512).unwrap().is_match("abc123"));
        for bad in [
            "[invalid",
            "(?P abc",
            "(?=a)",
            r"(a)\1",
            r"\w{100}{100}{100}",
        ] {
            assert!(
                matches!(compile_pattern(bad, 512), Err(PatternError::Invalid(_))),
                "{bad}"
            );
        }
        assert!(matches!(
            compile_pattern("(a+)+$", 512),
            Err(PatternError::NestedQuantifier)
        ));
        assert!(matches!(
            compile_pattern("ab", 0),
            Err(PatternError::TooLong { max: 0, .. })
        ));
        assert!(compile_pattern("a", 0).is_ok());
        assert_eq!(validate_watch_pattern("(?i)abc"), Ok(()));
        for p in ["(?P<a>b)", "((a|b)c)", r"(?P<word>\w+)"] {
            assert!(compile_pattern(p, 512).is_ok(), "{p}");
        }
    }

    #[test]
    fn counted_quantifiers() {
        let q = |s: &str| counted_quantifier(&s.chars().collect::<Vec<_>>(), 1);
        assert!(q("a{3}") && q("a{2,}") && q("a{2,5}") && q("a{²}"));
        for s in ["a{", "a{}", "a{,5}", "a{x}", "a{2,x}", "a{½}"] {
            assert!(!q(s), "{s}");
        }
        assert!(!is_digits("") && is_digits("123") && !is_digits("12a"));
    }
}
