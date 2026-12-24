// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! 16-color to 256-color and truecolor upgrades.

use std::sync::LazyLock;

use regex::{Captures, Regex};

use super::dialects::static_regex;
use super::{color256_to_rgb, decimal_value, Rgb, DEFAULT_PALETTE};

static SGR: LazyLock<Regex> = LazyLock::new(|| static_regex(r"\x1b\[([0-9;]*)m"));
/// Legacy BBS palette tokens `{P#}`/`{T#}`.
static TOKEN: LazyLock<Regex> = LazyLock::new(|| static_regex(r"\{([PT])(\d{1,3})\}"));

/// Maps a 16-color SGR code to (palette index 0-15, is foreground).
fn map_index(code: u32) -> Option<(usize, bool)> {
    let (idx, fg) = match code {
        30..=37 => (code - 30, true),
        90..=97 => (8 + code - 90, true),
        40..=47 => (code - 40, false),
        100..=107 => (8 + code - 100, false),
        _ => return None,
    };
    Some((usize::try_from(idx).ok()?, fg))
}

/// Python's `str(int(p))` for a non-empty ASCII digit string.
fn normalize_digits(p: &str) -> &str {
    match p.trim_start_matches('0') {
        "" => "0",
        trimmed => trimmed,
    }
}

/// Rewrites the 16-color codes of every SGR sequence in `text`.
///
/// A sequence with an empty parameter list, an extended-color introducer
/// (`38`/`48`) or nothing but separators is left untouched. A bold parameter
/// selects the bright entry for foreground colors.
fn convert_sgr(text: &str, emit: impl Fn(usize, bool) -> String) -> String {
    SGR.replace_all(text, |c: &Captures<'_>| {
        let parts: Vec<&str> = c[1].split(';').collect();
        if parts.iter().any(|p| *p == "38" || *p == "48") {
            return c[0].to_owned();
        }
        let bold = parts.contains(&"1");
        let out: Vec<String> = parts
            .iter()
            .filter(|p| !p.is_empty())
            .map(|p| {
                let digits = normalize_digits(p);
                match digits.parse().ok().and_then(map_index) {
                    Some((idx, fg)) if fg && bold && idx < 8 => emit(idx + 8, fg),
                    Some((idx, fg)) => emit(idx, fg),
                    None => digits.to_owned(),
                }
            })
            .collect();
        if out.is_empty() {
            c[0].to_owned()
        } else {
            format!("\x1b[{}m", out.join(";"))
        }
    })
    .into_owned()
}

/// Replaces `{P#}`/`{T#}` tokens using `emit(is_foreground, index)`.
fn convert_tokens(text: &str, emit: impl Fn(bool, usize) -> String) -> String {
    TOKEN
        .replace_all(text, |c: &Captures<'_>| {
            let index = usize::try_from(decimal_value(&c[2]) % 16).unwrap_or(0);
            emit(&c[1] == "P", index)
        })
        .into_owned()
}

/// Replaces 16-color SGR sequences and `{P#}`/`{T#}` tokens with 256-color
/// equivalents. `None` selects [`DEFAULT_PALETTE`].
#[must_use]
pub fn upgrade_to_256(text: &str, palette: Option<&[u8; 16]>) -> String {
    let pal = palette.unwrap_or(&DEFAULT_PALETTE);
    let text = convert_tokens(text, |fg, idx| {
        format!("{{{}{}}}", if fg { 'F' } else { 'B' }, pal[idx])
    });
    convert_sgr(&text, |idx, fg| {
        format!("{};5;{}", if fg { 38 } else { 48 }, pal[idx])
    })
}

/// Replaces 16-color SGR sequences and `{P#}`/`{T#}` tokens with 24-bit
/// truecolor equivalents. `None` selects [`DEFAULT_PALETTE`].
#[must_use]
pub fn upgrade_to_truecolor(text: &str, palette: Option<&[u8; 16]>) -> String {
    let colors: [Rgb; 16] = palette.unwrap_or(&DEFAULT_PALETTE).map(color256_to_rgb);
    let params = |idx: usize, fg: bool| {
        let Rgb { r, g, b } = colors[idx];
        format!("{};2;{r};{g};{b}", if fg { 38 } else { 48 })
    };
    let text = convert_tokens(text, |fg, idx| format!("\x1b[{}m", params(idx, fg)));
    convert_sgr(&text, params)
}

#[cfg(test)]
mod tests;
