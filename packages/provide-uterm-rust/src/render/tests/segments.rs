// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

use crate::ansi::Rgb;
use crate::render::*;

fn rgb(r: u8, g: u8, b: u8) -> Rgb {
    Rgb { r, g, b }
}

#[test]
fn nearest_16_exact_and_nearby() {
    assert_eq!(nearest_16(rgb(0, 0, 0)), (30, 40));
    assert_eq!(nearest_16(rgb(255, 255, 255)), (97, 107));
    assert_eq!(nearest_16(rgb(160, 10, 10)).0, 31);
}

#[test]
fn nearest_256_cube_and_gray() {
    // The first of two exact matches (15 and 231) wins.
    assert_eq!(nearest_256(rgb(255, 255, 255)), 15);
    assert_eq!(nearest_256(rgb(128, 128, 128)), 244);
    assert_eq!(nearest_256(rgb(8, 8, 8)), 232);
    assert_eq!(nearest_256(rgb(0, 95, 255)), 27);
}

#[test]
fn sgr_emitters() {
    let (red, black) = (rgb(255, 0, 0), rgb(0, 0, 0));
    assert_eq!(sgr_truecolor(red, black), "\x1b[38;2;255;0;0;48;2;0;0;0m");
    assert_eq!(sgr_256(red, black), "\x1b[38;5;196;48;5;0m");
    // Pure red is nearer to base red than to bright red.
    assert_eq!(sgr_16(red, black), "\x1b[31;40m");
    assert_eq!(sgr_16(rgb(170, 0, 0), black), "\x1b[31;40m");
    assert_eq!(
        ColorMode::Truecolor.sgr(red, black),
        sgr_truecolor(red, black)
    );
    assert_eq!(ColorMode::Xterm256.sgr(red, black), sgr_256(red, black));
    assert_eq!(ColorMode::Ansi16.sgr(red, black), sgr_16(red, black));
}

#[test]
fn color_mode_names() {
    for mode in ColorMode::ALL {
        assert_eq!(mode.to_string().parse(), Ok(mode));
    }
    let error = "bogus".parse::<ColorMode>().unwrap_err();
    assert_eq!(error.to_string(), r#"unknown color mode "bogus""#);
}

fn seg(text: &str, color: Option<&'static str>, bold: bool) -> Segment {
    Segment {
        text: text.to_owned(),
        color,
        bold,
    }
}

#[test]
fn ansi_segments() {
    let (red, green) = (Some("red"), Some("green"));
    let cases = [
        (
            "\x1b[31mred\x1b[0m plain",
            vec![seg("red", red, false), seg(" plain", None, false)],
        ),
        (
            "\x1b[1;32mbold green\x1b[22m dim\x1b[92m bright",
            vec![
                seg("bold green", green, true),
                seg(" dim", green, false),
                seg(" bright", green, true),
            ],
        ),
        // Adjacent runs of one style merge.
        (
            "a\x1b[31m\x1b[31mb",
            vec![seg("a", None, false), seg("b", red, false)],
        ),
        ("x\x1b[39my", vec![seg("xy", None, false)]),
        // Other escapes carry no text.
        (
            "\x1b[2J\x1b[Hclear\x1b[31;1mred",
            vec![seg("clear", None, false), seg("red", red, true)],
        ),
        // ESC and one character: the "B" of a designation survives.
        ("\x1b(Bx", vec![seg("Bx", None, false)]),
        ("a\x1b\nb", vec![seg("a\nb", None, false)]),
        ("tail\x1b", vec![seg("tail", None, false)]),
        ("\x1béx", vec![seg("x", None, false)]),
        // Python's pattern takes "ESC [" when no final byte follows.
        ("\x1b[12\u{e9}", vec![seg("12é", None, false)]),
        // Extended color operands are not codes of their own.
        (
            "\x1b[38;5;196mx\x1b[0m\x1b[48;2;1;2;3;31my",
            vec![seg("x", None, false), seg("y", red, false)],
        ),
        ("\x1b[38ma", vec![seg("a", None, false)]),
        ("\x1b[38;5;31m\x1b[38;2;31ma", vec![seg("a", None, false)]),
        // An empty parameter is 0.
        (
            "\x1b[31ma\x1b[mb\x1b[;31mc",
            vec![
                seg("a", red, false),
                seg("b", None, false),
                seg("c", red, false),
            ],
        ),
        // A parameter too large for any integer selects nothing.
        ("\x1b[99999999999999999999;31ma", vec![seg("a", red, false)]),
        (
            "\x1b[36m╔══╗\x1b[0m",
            vec![seg("╔══╗", Some("cyan"), false)],
        ),
        ("", vec![]),
        ("\x1b[31m\x1b[0m", vec![]),
    ];
    for (input, want) in cases {
        assert_eq!(ansi_to_segments(input), want, "{input:?}");
    }
}

#[test]
fn token_segments() {
    assert_eq!(
        tokens_to_segments("{+g}go{-x} plain"),
        [seg("go", Some("green"), true), seg(" plain", None, false)]
    );
}
