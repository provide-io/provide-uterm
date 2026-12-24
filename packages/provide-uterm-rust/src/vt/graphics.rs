// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! SGR lookup tables, mirroring `pyte.graphics`.

use std::sync::LazyLock;

/// The color name an ANSI (30-37, 39) foreground code selects.
pub(super) fn fg_ansi(code: i64) -> Option<&'static str> {
    Some(match code {
        30 => "black",
        31 => "red",
        32 => "green",
        33 => "brown",
        34 => "blue",
        35 => "magenta",
        36 => "cyan",
        37 => "white",
        39 => "default",
        _ => return None,
    })
}

/// The color name an ANSI (40-47, 49) background code selects.
pub(super) fn bg_ansi(code: i64) -> Option<&'static str> {
    match code {
        40..=49 => fg_ansi(code - 10),
        _ => None,
    }
}

/// The color name an aixterm high-intensity foreground code selects.
pub(super) fn fg_aixterm(code: i64) -> Option<&'static str> {
    Some(match code {
        90 => "brightblack",
        91 => "brightred",
        92 => "brightgreen",
        93 => "brightbrown",
        94 => "brightblue",
        95 => "brightmagenta",
        96 => "brightcyan",
        97 => "brightwhite",
        _ => return None,
    })
}

/// The color name an aixterm high-intensity background code selects. The
/// `bfightmagenta` value reproduces a typo in `pyte.graphics.BG_AIXTERM`; it
/// is intentional, so that state matches pyte exactly.
pub(super) fn bg_aixterm(code: i64) -> Option<&'static str> {
    match code {
        105 => Some("bfightmagenta"),
        100..=107 => fg_aixterm(code - 10),
        _ => None,
    }
}

/// The 256-color palette as lowercase `rrggbb` strings, computed with the same
/// formula as `pyte.graphics.FG_BG_256`.
pub(super) static FG_BG_256: LazyLock<Vec<String>> = LazyLock::new(|| {
    let mut palette: Vec<String> = [
        "000000", "cd0000", "00cd00", "cdcd00", "0000ee", "cd00cd", "00cdcd", "e5e5e5", "7f7f7f",
        "ff0000", "00ff00", "ffff00", "5c5cff", "ff00ff", "00ffff", "ffffff",
    ]
    .map(str::to_owned)
    .to_vec();

    // Colors 16..=231: the 6x6x6 color cube.
    let steps = [0x00, 0x5f, 0x87, 0xaf, 0xd7, 0xff];
    for r in steps {
        for g in steps {
            for b in steps {
                palette.push(format!("{r:02x}{g:02x}{b:02x}"));
            }
        }
    }

    // Colors 232..=255: grayscale.
    for i in 0..24 {
        let v = 8 + i * 10;
        palette.push(format!("{v:02x}{v:02x}{v:02x}"));
    }
    palette
});
