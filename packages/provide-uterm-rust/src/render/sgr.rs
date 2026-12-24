// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! SGR sequence emitters for truecolor, 256-color and 16-color output.

use std::fmt;
use std::str::FromStr;

use super::palette::{nearest_16, nearest_256};
use crate::ansi::Rgb;

/// Which SGR sequences a color pair is written with.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum ColorMode {
    /// 24-bit color.
    #[default]
    Truecolor,
    /// The xterm 256-color palette.
    Xterm256,
    /// The classic 16 colors.
    Ansi16,
}

/// A color mode other than `truecolor`, `256` or `16`.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("unknown color mode {0:?}")]
pub struct UnknownColorMode(pub String);

impl ColorMode {
    /// Every mode.
    pub const ALL: [Self; 3] = [Self::Truecolor, Self::Xterm256, Self::Ansi16];

    /// The mode's name, as [`FromStr`] reads it.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Truecolor => "truecolor",
            Self::Xterm256 => "256",
            Self::Ansi16 => "16",
        }
    }

    /// The SGR sequence for `fg` over `bg` in this mode.
    #[must_use]
    pub fn sgr(self, fg: Rgb, bg: Rgb) -> String {
        match self {
            Self::Truecolor => sgr_truecolor(fg, bg),
            Self::Xterm256 => sgr_256(fg, bg),
            Self::Ansi16 => sgr_16(fg, bg),
        }
    }
}

impl fmt::Display for ColorMode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for ColorMode {
    type Err = UnknownColorMode;

    fn from_str(name: &str) -> Result<Self, Self::Err> {
        Self::ALL
            .into_iter()
            .find(|mode| mode.as_str() == name)
            .ok_or_else(|| UnknownColorMode(name.to_owned()))
    }
}

/// The truecolor SGR sequence for `fg` over `bg`.
#[must_use]
pub fn sgr_truecolor(fg: Rgb, bg: Rgb) -> String {
    format!(
        "\x1b[38;2;{};{};{};48;2;{};{};{}m",
        fg.r, fg.g, fg.b, bg.r, bg.g, bg.b
    )
}

/// The 256-color SGR sequence for `fg` over `bg`.
#[must_use]
pub fn sgr_256(fg: Rgb, bg: Rgb) -> String {
    format!("\x1b[38;5;{};48;5;{}m", nearest_256(fg), nearest_256(bg))
}

/// The 16-color SGR sequence for `fg` over `bg`.
#[must_use]
pub fn sgr_16(fg: Rgb, bg: Rgb) -> String {
    format!("\x1b[{};{}m", nearest_16(fg).0, nearest_16(bg).1)
}
