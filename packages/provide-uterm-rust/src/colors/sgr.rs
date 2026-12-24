// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! SGR parameter-list rewriting and the text-level downgrades.

use std::sync::LazyLock;

use regex::{Captures, Regex};

use super::{rgb_to_16_index, rgb_to_256, ColorMode};

/// The SGR escape pattern: `ESC [`, a possibly-empty parameter list, `m`.
pub const SGR_PATTERN: &str = r"\x1b\[([0-9;]*)m";

#[allow(clippy::expect_used)] // Reason: the pattern is a constant, exercised by tests.
static SGR: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(SGR_PATTERN).expect("SGR pattern compiles"));

const FG_16: [u8; 16] = [
    30, 34, 32, 36, 31, 35, 33, 37, 90, 94, 92, 96, 91, 95, 93, 97,
];
const BG_16: [u8; 16] = [
    40, 44, 42, 46, 41, 45, 43, 47, 100, 104, 102, 106, 101, 105, 103, 107,
];

/// Parses one color component. `None` unless it is all ASCII digits; values
/// too large for `i64` saturate, as they are clamped to 255 anyway.
fn parse_component(s: &str) -> Option<i64> {
    if s.is_empty() || !s.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    Some(s.parse().unwrap_or(i64::MAX))
}

/// The truecolor run `38;2;R;G;B` / `48;2;R;G;B` at the head of `parts`, as
/// (is foreground, R, G, B).
fn truecolor_run(parts: &[&str]) -> Option<(bool, i64, i64, i64)> {
    let &[intro @ ("38" | "48"), "2", r, g, b, ..] = parts else {
        return None;
    };
    Some((
        intro == "38",
        parse_component(r)?,
        parse_component(g)?,
        parse_component(b)?,
    ))
}

/// Rewrites an SGR parameter list, downgrading any truecolor runs, and
/// returns the full escape sequence.
///
/// [`ColorMode::Mode256`] maps to the xterm-256 cube; every other mode maps
/// to the base 16 colors.
#[must_use]
pub fn rewrite_params(params: &str, mode: ColorMode) -> String {
    let parts: Vec<&str> = params.split(';').collect();
    let mut out: Vec<String> = Vec::with_capacity(parts.len());
    let mut i = 0;
    while i < parts.len() {
        let Some((fg, r, g, b)) = truecolor_run(&parts[i..]) else {
            out.push(parts[i].to_owned());
            i += 1;
            continue;
        };
        if mode == ColorMode::Mode256 {
            out.push(if fg { "38" } else { "48" }.to_owned());
            out.push("5".to_owned());
            out.push(rgb_to_256(r, g, b).to_string());
        } else {
            let table = if fg { &FG_16 } else { &BG_16 };
            out.push(table[usize::from(rgb_to_16_index(r, g, b))].to_string());
        }
        i += 5;
    }
    format!("\x1b[{}m", out.join(";"))
}

fn downgrade(text: &str, mode: ColorMode) -> String {
    SGR.replace_all(text, |c: &Captures<'_>| rewrite_params(&c[1], mode))
        .into_owned()
}

/// Downgrades truecolor SGR sequences in `text` to xterm-256 codes.
#[must_use]
pub fn downgrade_to_256(text: &str) -> String {
    downgrade(text, ColorMode::Mode256)
}

/// Downgrades truecolor SGR sequences in `text` to base 16-color codes.
#[must_use]
pub fn downgrade_to_16(text: &str) -> String {
    downgrade(text, ColorMode::Mode16)
}

#[cfg(test)]
mod tests {
    use super::*;
    use ColorMode::{Mode16, Mode256};

    #[test]
    fn components() {
        for bad in ["", "x", "12a", "1 2"] {
            assert_eq!(parse_component(bad), None, "{bad:?}");
        }
        for (input, want) in [
            ("0", 0),
            ("010", 10),
            ("255", 255),
            ("000000000255", 255),
            ("9999999999", 9_999_999_999),
            ("99999999999999999999", i64::MAX),
        ] {
            assert_eq!(parse_component(input), Some(want), "{input:?}");
        }
    }

    #[test]
    fn rewrite() {
        let cases = [
            ("", Mode256, "\x1b[m"),
            ("", Mode16, "\x1b[m"),
            ("0", Mode256, "\x1b[0m"),
            ("1", Mode16, "\x1b[1m"),
            ("38;2;255;0;0", Mode256, "\x1b[38;5;196m"),
            ("48;2;0;255;0", Mode256, "\x1b[48;5;46m"),
            ("38;2;255;92;92", Mode16, "\x1b[91m"),
            ("48;2;92;92;255", Mode16, "\x1b[104m"),
            ("38;5;42", Mode256, "\x1b[38;5;42m"),
            ("38;5;42", Mode16, "\x1b[38;5;42m"),
            ("1;38;2;255;0;0", Mode256, "\x1b[1;38;5;196m"),
            ("38;2;255", Mode256, "\x1b[38;2;255m"),
            ("38;2;1;2", Mode256, "\x1b[38;2;1;2m"),
            ("38;2;x;y;z", Mode256, "\x1b[38;2;x;y;zm"),
            ("38;2;;0;0", Mode256, "\x1b[38;2;;0;0m"),
            (
                "1;38;2;255;0;0;48;2;0;255;0",
                Mode256,
                "\x1b[1;38;5;196;48;5;46m",
            ),
            ("48;2;0;0;0", Mode16, "\x1b[40m"),
            ("38;2;010;0;0", Mode16, "\x1b[30m"),
            ("38;2;9999999999;0;0", Mode256, "\x1b[38;5;196m"),
        ];
        for (params, mode, want) in cases {
            assert_eq!(rewrite_params(params, mode), want, "{params:?} {mode:?}");
        }
    }

    #[test]
    fn downgrades() {
        assert_eq!(
            downgrade_to_256("\x1b[38;2;255;0;0mhello\x1b[0m"),
            "\x1b[38;5;196mhello\x1b[0m"
        );
        assert_eq!(
            downgrade_to_16("\x1b[38;2;255;92;92mhello\x1b[0m"),
            "\x1b[91mhello\x1b[0m"
        );
        let already = "\x1b[38;5;42mhello\x1b[0m";
        assert_eq!(downgrade_to_256(already), already);
        let already = "\x1b[31mhello\x1b[0m";
        assert_eq!(downgrade_to_16(already), already);
        assert_eq!(downgrade_to_256("no colors here"), "no colors here");
        assert_eq!(downgrade_to_16("no colors here"), "no colors here");
        assert_eq!(
            downgrade_to_256("\x1b[38;2;255;0;0ma\x1b[0mb\x1b[38;2;0;255;0mc\x1b[0m"),
            "\x1b[38;5;196ma\x1b[0mb\x1b[38;5;46mc\x1b[0m"
        );
        assert_eq!(downgrade_to_256("\x1b[m"), "\x1b[m");
    }

    #[test]
    fn sgr_pattern() {
        let params = |s| SGR.captures(s).map(|c| c[1].to_owned());
        assert_eq!(
            params("\x1b[38;2;255;0;0m").as_deref(),
            Some("38;2;255;0;0")
        );
        assert_eq!(params("\x1b[m").as_deref(), Some(""));
        assert_eq!(params("\x1b[2J"), None);
    }
}
