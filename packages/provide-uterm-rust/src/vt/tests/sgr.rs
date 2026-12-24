// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Graphic rendition (Go `sgr_test.go`).

use super::feed_new;
use crate::vt::{Char, Screen};

fn attrs_after(data: &str) -> Char {
    feed_new(data).cursor().attrs.clone()
}

#[test]
fn basic_colors_and_styles() {
    // `dim` stays false: pyte has no dim attribute.
    assert_eq!(
        attrs_after("\x1b[1;3;4;5;7;9;31;42m"),
        Char {
            fg: "red".into(),
            bg: "green".into(),
            bold: true,
            italics: true,
            underscore: true,
            blink: true,
            reverse: true,
            strikethrough: true,
            ..Char::default()
        }
    );
    assert_eq!(
        attrs_after("\x1b[1;3;4;5;7;9m\x1b[22;23;24;25;27;29m"),
        Char::default()
    );
}

#[test]
fn reset_variants() {
    assert_eq!(attrs_after("\x1b[1;31m\x1b[m"), Char::default());

    // A 0 in a longer list resets, and later codes then apply.
    let a = attrs_after("\x1b[1;31m\x1b[0;44m");
    assert_eq!((a.bold, &*a.fg, &*a.bg), (false, "default", "blue"));

    // Direct API: no codes resets too.
    let mut s = Screen::new(80, 24);
    s.select_graphic_rendition(&[1, 31]);
    s.select_graphic_rendition(&[]);
    assert_eq!(s.cursor().attrs, Char::default());
}

#[test]
fn unknown_codes_are_ignored() {
    assert_eq!(attrs_after("\x1b[2;6;8;21;51m"), Char::default());
}

#[test]
fn aixterm_colors() {
    let a = attrs_after("\x1b[91;103m");
    assert_eq!((&*a.fg, &*a.bg), ("brightred", "brightbrown"));
    // pyte's BG_AIXTERM has a typo for 105, which parity reproduces.
    assert_eq!(attrs_after("\x1b[105m").bg, "bfightmagenta");
}

#[test]
fn palette_colors() {
    assert_eq!(attrs_after("\x1b[38;5;196m").fg, "ff0000");
    assert_eq!(attrs_after("\x1b[48;5;21m").bg, "0000ff");
    assert_eq!(attrs_after("\x1b[38;5;232m").fg, "080808");
    assert_eq!(attrs_after("\x1b[38;5;7m").fg, "e5e5e5");
    // Out-of-range index: consumed and ignored, later codes still apply.
    assert_eq!(attrs_after("\x1b[38;5;300;31m").fg, "red");
    // Truncated forms are swallowed.
    assert_eq!(attrs_after("\x1b[38;5m"), Char::default());
    assert_eq!(attrs_after("\x1b[38m"), Char::default());
    // An unknown extended mode consumes its introducer parameter.
    assert_eq!(attrs_after("\x1b[38;7;31m").fg, "red");
}

#[test]
fn true_colors() {
    assert_eq!(attrs_after("\x1b[38;2;255;128;0m").fg, "ff8000");
    assert_eq!(attrs_after("\x1b[48;2;1;2;3m").bg, "010203");
    // Components above 255 format to wider hex, like pyte.
    assert_eq!(attrs_after("\x1b[48;2;300;1;2m").bg, "12c0102");
    // Truncated truecolor consumes the rest without effect.
    assert_eq!(attrs_after("\x1b[38;2;10;20m"), Char::default());
}

#[test]
fn mixed_extended_run() {
    let a = attrs_after("\x1b[1;38;5;10;48;2;9;9;9;4m");
    assert!(a.bold && a.underscore);
    assert_eq!((&*a.fg, &*a.bg), ("00ff00", "090909"));
}

#[test]
fn reset_under_screen_reverse_keeps_reverse() {
    assert!(attrs_after("\x1b[?5h\x1b[0m").reverse);
}
