// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Built-in BBS color-token dialects: brace tokens, extended tokens, tilde
//! codes and pipe codes. Port of `provide.uterm._ansi_dialects`.

use std::sync::LazyLock;

use regex::{Captures, Regex};

use super::decimal_value;

/// Compiles a pattern that is a literal in this crate.
#[allow(clippy::expect_used)] // Reason: only literal patterns, each exercised by tests.
pub(super) fn static_regex(pattern: &str) -> Regex {
    Regex::new(pattern).expect("built-in pattern compiles")
}

static EXT_TOKEN: LazyLock<Regex> = LazyLock::new(|| static_regex(r"\{([FBPT])(\d{1,3})\}"));
static TILDE: LazyLock<Regex> = LazyLock::new(|| static_regex(r"~(.)"));
/// `{+c}`/`{-x}` style tokens plus `{NK}`, `{T}` and `{t}`.
static BRACE_3: LazyLock<Regex> =
    LazyLock::new(|| static_regex(r"\{[+\-][a-zA-Z]\}|\{NK\}|\{T\}|\{t\}"));
/// The TWGS-specific `{+Bw}`/`{-Bw}` header tokens.
static BRACE_4: LazyLock<Regex> = LazyLock::new(|| static_regex(r"\{[+\-]Bw\}"));
static PIPE: LazyLock<Regex> = LazyLock::new(|| static_regex(r"\|(\d{2})"));

fn brace_sequence(token: &str) -> Option<&'static str> {
    Some(match token {
        "{+c}" => "\x1b[1;36m",
        "{-c}" => "\x1b[0;36m",
        "{+r}" => "\x1b[1;31m",
        "{-r}" => "\x1b[0;31m",
        "{+g}" => "\x1b[1;32m",
        "{-g}" => "\x1b[0;32m",
        "{+y}" => "\x1b[1;33m",
        "{-y}" => "\x1b[0;33m",
        "{+b}" => "\x1b[1;34m",
        "{-b}" => "\x1b[0;34m",
        "{+m}" => "\x1b[1;35m",
        "{-m}" => "\x1b[0;35m",
        "{+w}" | "{+Bw}" => "\x1b[1;37m",
        "{-w}" => "\x1b[0;37m",
        "{+k}" => "\x1b[1;30m",
        "{-k}" => "\x1b[0;30m",
        "{-x}" | "{NK}" | "{t}" => "\x1b[0m",
        "{T}" => "\x1b[1m",
        _ => return None,
    })
}

/// Renders a (polarity, color character) pair; unknown colors yield "".
fn emit_color(polarity: char, color: char) -> String {
    if color == 'x' {
        return "\x1b[0m".to_owned();
    }
    let code = match color {
        'k' => 30,
        'r' => 31,
        'g' => 32,
        'y' => 33,
        'b' => 34,
        'm' => 35,
        'c' => 36,
        'w' => 37,
        _ => return String::new(),
    };
    if polarity == '+' {
        format!("\x1b[0;1;{code}m")
    } else {
        format!("\x1b[0;{code}m")
    }
}

/// The (polarity, color character) pair a tilde code stands for.
fn tilde_pair(code: &str) -> Option<(char, char)> {
    Some(match code {
        "1" | "g" | "G" => ('+', 'g'),
        "2" | "w" | "W" => ('+', 'w'),
        "3" | "c" | "C" => ('+', 'c'),
        "4" | "r" | "R" | "E" => ('+', 'r'),
        "5" | "m" | "M" => ('+', 'm'),
        "6" | "y" | "Y" => ('+', 'y'),
        "b" | "B" => ('+', 'b'),
        "7" | "d" | "D" => ('-', 'w'),
        "0" => ('-', 'x'),
        _ => return None,
    })
}

/// Converts `{F###}`/`{B###}`/`{P#}`/`{T#}` tokens to ANSI escapes.
pub(super) fn handle_extended_tokens(text: &str) -> String {
    EXT_TOKEN
        .replace_all(text, |c: &Captures<'_>| {
            let value = decimal_value(&c[2]);
            let index = value % 16;
            let bright = index >= 8;
            match &c[1] {
                "F" => format!("\x1b[38;5;{value}m"),
                "B" => format!("\x1b[48;5;{value}m"),
                "P" => format!("\x1b[{}m", if bright { 82 } else { 30 } + index),
                _ => format!("\x1b[{}m", if bright { 92 } else { 40 } + index),
            }
        })
        .into_owned()
}

/// Converts `~N` tilde codes; unknown codes pass through.
pub(super) fn handle_tilde_codes(text: &str) -> String {
    TILDE
        .replace_all(text, |c: &Captures<'_>| match tilde_pair(&c[1]) {
            Some((polarity, color)) => emit_color(polarity, color),
            None => c[0].to_owned(),
        })
        .into_owned()
}

fn replace_brace_token(c: &Captures<'_>) -> String {
    brace_sequence(&c[0]).map_or_else(|| c[0].to_owned(), str::to_owned)
}

/// Converts `{+c}`/`{-x}` brace tokens, longest form first.
pub(super) fn handle_brace_tokens(text: &str) -> String {
    let text = BRACE_4.replace_all(text, replace_brace_token);
    BRACE_3.replace_all(&text, replace_brace_token).into_owned()
}

/// The escape for a two-digit pipe code, keyed by its exact text.
fn pipe_sequence(code: &str) -> Option<String> {
    // DOS color order mapped to ANSI SGR codes.
    const FG: [u32; 8] = [30, 34, 32, 36, 31, 35, 33, 37];
    const BG: [u32; 8] = [40, 44, 42, 46, 41, 45, 43, 47];
    // Unicode digits fail this parse, as they miss Python's ASCII-keyed table.
    let n: usize = code.parse().ok()?;
    let sgr = match n {
        0..=7 => FG[n],
        8..=15 => FG[n - 8] + 60,
        16..=23 => BG[n - 16],
        _ => return None,
    };
    Some(format!("\x1b[{sgr}m"))
}

/// Converts `|00`-`|23` pipe codes; other codes pass through.
pub(super) fn handle_pipe_codes(text: &str) -> String {
    PIPE.replace_all(text, |c: &Captures<'_>| {
        pipe_sequence(&c[1]).unwrap_or_else(|| c[0].to_owned())
    })
    .into_owned()
}

#[cfg(test)]
mod tests;
