// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Color-mode dispatch for text and byte streams.

use std::borrow::Cow;
use std::sync::LazyLock;

use regex::bytes::{Captures, Regex};

use super::{downgrade_to_16, downgrade_to_256, rewrite_params, SGR_PATTERN};

/// The color-mode filter to apply.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ColorMode {
    /// Data is returned unchanged.
    Passthrough,
    /// Truecolor SGR becomes xterm-256.
    Mode256,
    /// Truecolor SGR becomes the base 16 colors.
    Mode16,
}

#[allow(clippy::expect_used)] // Reason: the pattern is a constant, exercised by tests.
static SGR_BYTES: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(SGR_PATTERN).expect("SGR pattern compiles"));

/// A color-mode name other than `passthrough`, `256` or `16`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("color mode must be \"passthrough\", \"256\" or \"16\"")]
pub struct UnknownColorMode;

impl std::str::FromStr for ColorMode {
    type Err = UnknownColorMode;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s {
            "passthrough" => Ok(Self::Passthrough),
            "256" => Ok(Self::Mode256),
            "16" => Ok(Self::Mode16),
            _ => Err(UnknownColorMode),
        }
    }
}

/// Applies a color-mode filter to text.
#[must_use]
pub fn apply_color_mode(data: &str, mode: ColorMode) -> Cow<'_, str> {
    match mode {
        ColorMode::Passthrough => Cow::Borrowed(data),
        ColorMode::Mode256 => Cow::Owned(downgrade_to_256(data)),
        ColorMode::Mode16 => Cow::Owned(downgrade_to_16(data)),
    }
}

/// Applies a color-mode filter to raw bytes.
///
/// Python decodes the bytes as latin-1, rewrites, and re-encodes. The SGR
/// pattern is pure ASCII, so matching the bytes directly is equivalent.
#[must_use]
pub fn apply_color_mode_bytes(data: &[u8], mode: ColorMode) -> Cow<'_, [u8]> {
    if mode == ColorMode::Passthrough {
        return Cow::Borrowed(data);
    }
    SGR_BYTES.replace_all(data, |c: &Captures<'_>| {
        // The parameter class is ASCII, so this is lossless.
        rewrite_params(&String::from_utf8_lossy(&c[1]), mode).into_bytes()
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use ColorMode::{Mode16, Mode256, Passthrough};

    #[test]
    fn mode_names() {
        assert_eq!("passthrough".parse(), Ok(Passthrough));
        assert_eq!("256".parse(), Ok(Mode256));
        assert_eq!("16".parse(), Ok(Mode16));
        for bad in ["", "8", "Passthrough", "256 "] {
            assert_eq!(bad.parse::<ColorMode>(), Err(UnknownColorMode), "{bad:?}");
        }
    }

    #[test]
    fn text() {
        let red = "\x1b[38;2;255;0;0mhello\x1b[0m";
        let cases = [
            (red, Passthrough, red),
            (red, Mode256, "\x1b[38;5;196mhello\x1b[0m"),
            (
                "\x1b[38;2;255;92;92mhello\x1b[0m",
                Mode16,
                "\x1b[91mhello\x1b[0m",
            ),
            ("", Mode256, ""),
            ("", Mode16, ""),
            ("", Passthrough, ""),
            ("plain", Mode256, "plain"),
        ];
        for (input, mode, want) in cases {
            assert_eq!(apply_color_mode(input, mode), want, "{input:?} {mode:?}");
        }
    }

    #[test]
    fn bytes() {
        let red: &[u8] = b"\x1b[38;2;255;0;0mhello\x1b[0m";
        let cases: [(&[u8], ColorMode, &[u8]); 8] = [
            (red, Passthrough, red),
            (red, Mode256, b"\x1b[38;5;196mhello\x1b[0m"),
            (
                b"\x1b[38;2;255;92;92mhello\x1b[0m",
                Mode16,
                b"\x1b[91mhello\x1b[0m",
            ),
            (
                b"\xe2\x98\x85\xff\x1b[38;2;255;0;0m!\x1b[0m",
                Mode256,
                b"\xe2\x98\x85\xff\x1b[38;5;196m!\x1b[0m",
            ),
            (b"", Mode256, b""),
            (b"", Mode16, b""),
            (b"", Passthrough, b""),
            (b"plain", Mode16, b"plain"),
        ];
        for (input, mode, want) in cases {
            assert_eq!(&*apply_color_mode_bytes(input, mode), want, "{mode:?}");
        }
    }
}
