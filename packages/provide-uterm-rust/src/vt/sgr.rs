// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Select Graphic Rendition handling.

use std::borrow::Cow;

use super::graphics::{bg_aixterm, bg_ansi, fg_aixterm, fg_ansi, FG_BG_256};
use super::{Char, Screen};

impl Screen {
    /// Sets display attributes on the cursor (SGR).
    ///
    /// Recognized codes match pyte exactly: reset (0), bold, italics,
    /// underscore, blink, reverse and strikethrough and their resets, the
    /// 16 ANSI and aixterm colors, and extended 256-color (`38;5;N`) and
    /// truecolor (`38;2;R;G;B`) selections. Unknown codes are ignored; no
    /// codes at all is a reset.
    pub fn select_graphic_rendition(&mut self, attrs: &[i64]) {
        if attrs.is_empty() || attrs == [0] {
            self.cursor.attrs = self.default_char();
            return;
        }

        let default = self.default_char();
        let work = &mut self.cursor.attrs;
        let mut i = 0;
        while let Some(&attr) = attrs.get(i) {
            i += 1;
            if attr == 0 {
                work.clone_from(&default);
            } else if let Some(color) = fg_ansi(attr).or_else(|| fg_aixterm(attr)) {
                work.fg = Cow::Borrowed(color);
            } else if let Some(color) = bg_ansi(attr).or_else(|| bg_aixterm(attr)) {
                work.bg = Cow::Borrowed(color);
            } else if attr == 38 || attr == 48 {
                let (color, next) = extended_color(attrs, i, self.keep_index);
                i = next;
                match color {
                    Some(color) if attr == 38 => work.fg = color,
                    Some(color) => work.bg = color,
                    None => {}
                }
            } else {
                if self.keep_index {
                    match attr {
                        2 => work.dim = true,
                        22 => work.dim = false,
                        8 => work.concealed = true,
                        28 => work.concealed = false,
                        _ => {}
                    }
                }
                apply_text_attr(work, attr);
            }
        }
    }
}

/// Applies an SGR text style code (`pyte.graphics.TEXT`); others are ignored.
fn apply_text_attr(c: &mut Char, attr: i64) {
    match attr {
        1 => c.bold = true,
        3 => c.italics = true,
        4 => c.underscore = true,
        5 => c.blink = true,
        7 => c.reverse = true,
        9 => c.strikethrough = true,
        22 => c.bold = false,
        23 => c.italics = false,
        24 => c.underscore = false,
        25 => c.blink = false,
        27 => c.reverse = false,
        29 => c.strikethrough = false,
        _ => {}
    }
}

/// Reads the parameters following SGR 38/48 from `attrs[i]` on, returning the
/// color they select and the next unconsumed index. Out-of-range palette
/// indices and truncated lists consume their parameters without effect,
/// matching pyte's swallowed `IndexError`.
fn extended_color(attrs: &[i64], i: usize, indexed: bool) -> (Option<Cow<'static, str>>, usize) {
    match attrs.get(i) {
        // 256-color palette.
        Some(5) => {
            let Some(&index) = attrs.get(i + 1) else {
                return (None, i + 1);
            };
            let color = usize::try_from(index)
                .ok()
                .and_then(|index| FG_BG_256.get(index))
                .map(|hex| {
                    if indexed {
                        Cow::Owned(format!("@{index}"))
                    } else {
                        Cow::Borrowed(hex.as_str())
                    }
                });
            (color, i + 2)
        }
        // 24-bit color.
        Some(2) => match attrs.get(i + 1..i + 4) {
            Some([r, g, b]) => (Some(Cow::Owned(format!("{r:02x}{g:02x}{b:02x}"))), i + 4),
            _ => (None, attrs.len()),
        },
        Some(_) => (None, i + 1),
        None => (None, i),
    }
}
