// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! `CPython` `repr()` for floats and strings.

use std::fmt::Write as _;

/// Formats `value` exactly as `CPython`'s `repr(float)`.
///
/// Both runtimes produce the shortest digits that round-trip; they differ on
/// layout. `CPython` uses exponential notation iff the decimal point position
/// is `<= -4` or `> 16`, pads the exponent to two digits, and keeps `.0` on
/// integral values.
#[must_use]
pub fn float_repr(value: f64) -> String {
    if value.is_nan() {
        return "nan".to_owned();
    }
    if value.is_infinite() {
        return if value > 0.0 { "inf" } else { "-inf" }.to_owned();
    }
    // Shortest round-trip scientific form, e.g. "1.5e0", "1e16", "-0e0".
    let mut scientific = format!("{value:e}");
    // Between two equally short candidates CPython takes the one nearest the
    // exact value, ties to even; fixed-precision formatting rounds that way.
    let mantissa = scientific.split('e').next().unwrap_or_default();
    let decimals = mantissa.split_once('.').map_or(0, |(_, tail)| tail.len());
    let nearest = format!("{value:.decimals$e}");
    if nearest.parse::<f64>() == Ok(value) {
        scientific = nearest;
    }
    let (sign, magnitude) = match scientific.strip_prefix('-') {
        Some(rest) => ("-", rest),
        None => ("", scientific.as_str()),
    };
    let (mantissa, exponent) = magnitude.split_once('e').unwrap_or((magnitude, "0"));
    let digits = mantissa.replace('.', "");
    let point = exponent.parse::<i32>().unwrap_or(0) + 1;
    let body = if point <= -4 || point > 16 {
        exponential(&digits, point)
    } else {
        fixed(&digits, point)
    };
    format!("{sign}{body}")
}

/// Fixed notation, with the decimal point after `point` digits.
fn fixed(digits: &str, point: i32) -> String {
    let Ok(point) = usize::try_from(point) else {
        return format!("0.{}{digits}", "0".repeat(point.unsigned_abs() as usize));
    };
    if point == 0 {
        format!("0.{digits}")
    } else if point >= digits.len() {
        format!("{digits}{}.0", "0".repeat(point - digits.len()))
    } else {
        let (whole, fraction) = digits.split_at(point);
        format!("{whole}.{fraction}")
    }
}

/// Exponential notation with a signed, at-least-two-digit exponent.
fn exponential(digits: &str, point: i32) -> String {
    let (head, tail) = digits.split_at(1);
    let dot = if tail.is_empty() { "" } else { "." };
    let exponent = point - 1;
    let sign = if exponent < 0 { '-' } else { '+' };
    format!("{head}{dot}{tail}e{sign}{:02}", exponent.unsigned_abs())
}

/// Formats `text` as `CPython`'s `repr(str)`.
///
/// Python switches quote style rather than escaping, so a string holding an
/// apostrophe and no double quote is written in double quotes. Control
/// characters are escaped; other non-ASCII text is written as-is, which
/// approximates `CPython`'s printable table (exotic unprintable code points
/// above U+00FF are not escaped here).
#[must_use]
pub fn str_repr(text: &str) -> String {
    let quote = if text.contains('\'') && !text.contains('"') {
        '"'
    } else {
        '\''
    };
    let mut out = String::with_capacity(text.len() + 2);
    out.push(quote);
    for ch in text.chars() {
        match ch {
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if c == quote => {
                out.push('\\');
                out.push(c);
            }
            c if c < ' ' || ('\u{7f}'..='\u{a0}').contains(&c) || c == '\u{ad}' => {
                // Writing to a String cannot fail.
                let _ = write!(out, "\\x{:02x}", u32::from(c));
            }
            c => out.push(c),
        }
    }
    out.push(quote);
    out
}
