// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Cell styles and the SGR sequences that set them.

use std::borrow::Cow;

use crate::vt::Char;

/// The SGR foreground code of a 16-color name. `brown` and `brightbrown` are
/// pyte's names for SGR 33 and 93.
#[must_use]
pub fn fg_code(name: &str) -> Option<u8> {
    Some(match name {
        "black" => 30,
        "red" => 31,
        "green" => 32,
        "yellow" | "brown" => 33,
        "blue" => 34,
        "magenta" => 35,
        "cyan" => 36,
        "white" => 37,
        "brightblack" => 90,
        "brightred" => 91,
        "brightgreen" => 92,
        "brightyellow" | "brightbrown" => 93,
        "brightblue" => 94,
        "brightmagenta" => 95,
        "brightcyan" => 96,
        "brightwhite" => 97,
        _ => return None,
    })
}

/// The SGR background code of a 16-color name, `bfightmagenta` (pyte's
/// spelling of SGR 105) included.
#[must_use]
pub fn bg_code(name: &str) -> Option<u8> {
    match name {
        "bfightmagenta" => Some(105),
        _ => fg_code(name).map(|code| code + 10),
    }
}

/// A cell's render-relevant attributes. Colors are names, or six hex digits.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct Style {
    /// Foreground color.
    pub fg: Cow<'static, str>,
    /// Background color.
    pub bg: Cow<'static, str>,
    /// Bold.
    pub bold: bool,
    /// Faint intensity.
    pub dim: bool,
    /// Concealed glyphs.
    pub concealed: bool,
    /// Underscore.
    pub underscore: bool,
    /// Reverse video.
    pub reverse: bool,
    /// Blink.
    pub blink: bool,
    /// Italics.
    pub italics: bool,
    /// Strikethrough.
    pub strikethrough: bool,
}

impl Default for Style {
    /// The style of an absent cell.
    fn default() -> Self {
        Self {
            fg: Cow::Borrowed("default"),
            bg: Cow::Borrowed("default"),
            bold: false,
            dim: false,
            concealed: false,
            underscore: false,
            reverse: false,
            blink: false,
            italics: false,
            strikethrough: false,
        }
    }
}

/// The three channels of a six-digit hex color.
fn hex_channels(value: &str) -> Option<[u8; 3]> {
    let mut channels = [0; 3];
    hex::decode_to_slice(value, &mut channels).ok()?;
    Some(channels)
}

/// Appends the SGR codes of a color: none for `default` and for a name that is
/// no color, one for a 16-color name, truecolor operands for hex digits.
fn push_color(codes: &mut Vec<u8>, color: &str, named: Option<u8>, extended: u8) {
    if let Some(code) = named {
        codes.push(code);
    } else if let Some(index) = color.strip_prefix('@').and_then(|n| n.parse::<u8>().ok()) {
        codes.extend([extended, 5, index]);
    } else if let Some(channels) = hex_channels(color) {
        codes.extend([extended, 2]);
        codes.extend(channels);
    }
}

/// The SGR sequence that sets exactly `style`, whatever was set before.
///
/// It starts from a reset: relative to the previous cell's style, a cell that
/// dropped an attribute would keep it. Reverse video is SGR 7, not swapped
/// colors, which are no change at all when both are the default.
#[must_use]
pub fn style_to_sgr(style: &Style) -> String {
    let mut codes = vec![0];
    let flags = [
        (style.bold, 1),
        (style.dim, 2),
        (style.italics, 3),
        (style.underscore, 4),
        (style.blink, 5),
        (style.reverse, 7),
        (style.concealed, 8),
        (style.strikethrough, 9),
    ];
    codes.extend(flags.iter().filter(|(on, _)| *on).map(|(_, code)| *code));
    push_color(&mut codes, &style.fg, fg_code(&style.fg), 38);
    push_color(&mut codes, &style.bg, bg_code(&style.bg), 48);
    let codes: Vec<String> = codes.iter().map(u8::to_string).collect();
    format!("\x1b[{}m", codes.join(";"))
}

/// The render style of a [`Char`]; an empty color is the default one.
#[must_use]
pub fn cell_style(cell: &Char) -> Style {
    let color = |c: &Cow<'static, str>| {
        if c.is_empty() {
            Cow::Borrowed("default")
        } else {
            c.clone()
        }
    };
    Style {
        fg: color(&cell.fg),
        bg: color(&cell.bg),
        bold: cell.bold,
        dim: cell.dim,
        concealed: cell.concealed,
        underscore: cell.underscore,
        reverse: cell.reverse,
        blink: cell.blink,
        italics: cell.italics,
        strikethrough: cell.strikethrough,
    }
}
