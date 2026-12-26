// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Python's `int()` and `float()` of a text, which may have white space around
//! it, underscores between its digits, and the decimal digits of any script.

use std::sync::LazyLock;

use regex::Regex;

use super::strip;

/// `text` in ASCII and without underscores, or `None` where one of them is not
/// between two digits.
fn plain(text: &str) -> Option<String> {
    let mut plain = String::with_capacity(text.len());
    let mut separated = false;
    for c in strip(text).chars() {
        let digit = digit(c);
        let after_digit = plain.ends_with(|c: char| c.is_ascii_digit());
        if separated && digit.is_none() || c == '_' && !after_digit {
            return None;
        }
        separated = c == '_';
        if !separated {
            plain.push(digit.unwrap_or(c));
        }
    }
    (!separated).then_some(plain)
}

/// `int(text)` as its sign, if it has one, and its digits; `None` where it
/// raises.
pub(crate) fn int_text(text: &str) -> Option<String> {
    let plain = plain(text)?;
    let digits = plain.strip_prefix(['+', '-']).unwrap_or(&plain);
    let is_int = !digits.is_empty() && digits.bytes().all(|b| b.is_ascii_digit());
    is_int.then_some(plain)
}

/// `int(text)`, or `None` where it raises. One that does not fit counts as the
/// nearest that does.
pub(crate) fn parse_int(text: &str) -> Option<i64> {
    int_text(text).map(|digits| nearest(&digits))
}

/// The number of an [`int_text`], where all that can be wrong with it is that
/// it is too large.
fn nearest(digits: &str) -> i64 {
    let limit = if digits.starts_with('-') {
        i64::MIN
    } else {
        i64::MAX
    };
    digits.parse().unwrap_or(limit)
}

/// A whole number as Pydantic reads one from a text, as [`int_text`] has it: in
/// ASCII, and with a fraction of zeros if there is one.
pub(crate) fn lax_int_text(text: &str) -> Option<String> {
    let text = text.trim();
    let (whole, zeros) = text.split_once('.').unwrap_or((text, "0"));
    let is_whole = !zeros.is_empty() && zeros.bytes().all(|b| b == b'0');
    let whole = Some(whole).filter(|whole| is_whole && whole.is_ascii());
    // `int()` strips more.
    int_text(whole.filter(|whole| strip(whole).len() == whole.len())?)
}

/// The number of a [`lax_int_text`], or the nearest that fits.
pub(crate) fn lax_int(text: &str) -> Option<i64> {
    lax_int_text(text).map(|digits| nearest(&digits))
}

/// `float(text)`, or `None` where it raises. Infinities and what is no number
/// are floats too.
pub(crate) fn parse_float(text: &str) -> Option<f64> {
    plain(text)?.parse().ok()
}

/// The ASCII digit for a decimal digit of Unicode. They come in contiguous runs
/// of ten starting at zero, so its value is the distance from the start of the
/// run.
fn digit(c: char) -> Option<char> {
    static DIGIT: LazyLock<Option<Regex>> = LazyLock::new(|| Regex::new(r"^\d$").ok());
    if c.is_ascii() {
        return c.is_ascii_digit().then_some(c);
    }
    let is_digit = |c: char| {
        let pattern = DIGIT.as_ref();
        pattern.is_some_and(|re| re.is_match(c.encode_utf8(&mut [0; 4])))
    };
    if !is_digit(c) {
        return None;
    }
    let run = (0..u32::from(c)).rev();
    let before = run
        .take_while(|&code| char::from_u32(code).is_some_and(is_digit))
        .count();
    char::from_digit(u32::try_from(before % 10).ok()?, 10)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// By `int()` and by an `int` field of `Pydantic`.
    #[test]
    fn whole_numbers_in_a_text() {
        let nines = "9".repeat(30);
        for (text, int, lax) in [
            ("1_000", Some(1000), Some(1000)),
            (" 5 ", Some(5), Some(5)),
            ("+5", Some(5), Some(5)),
            ("-5", Some(-5), Some(-5)),
            ("-0", Some(0), Some(0)),
            ("0_1", Some(1), Some(1)),
            ("1.0", None, Some(1)),
            ("1_0.00", None, Some(10)),
            ("\u{663}", Some(3), None),
            ("\u{1c}5", Some(5), None),
            ("\u{b2}", None, None),
            ("1.5", None, None),
            ("1.", None, None),
            (".0", None, None),
            ("1__0", None, None),
            ("_1", None, None),
            ("1_", None, None),
            ("+-5", None, None),
            ("+", None, None),
            ("1 0", None, None),
            ("1 .0", None, None),
            ("1e3", None, None),
            ("", None, None),
            (nines.as_str(), Some(i64::MAX), Some(i64::MAX)),
            (&format!("-{nines}"), Some(i64::MIN), Some(i64::MIN)),
        ] {
            assert_eq!((parse_int(text), lax_int(text)), (int, lax), "{text:?}");
        }
    }

    /// By `float()`.
    #[test]
    fn numbers_in_a_text() {
        for (text, want) in [
            (" 1_0.2_5 ", Some(10.25)),
            ("1e1_0", Some(1e10)),
            ("\u{661}.\u{665}", Some(1.5)),
            ("-inf", Some(f64::NEG_INFINITY)),
            (".5", Some(0.5)),
            ("5.", Some(5.0)),
            ("1_.5", None),
            ("1._5", None),
            ("1e_5", None),
            ("", None),
            ("0x1", None),
        ] {
            assert_eq!(parse_float(text), want, "{text:?}");
        }
    }
}
