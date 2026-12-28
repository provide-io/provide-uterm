// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

use std::borrow::Cow;

use crate::render::*;
use crate::vt::{Char, Screen, Stream};

#[test]
fn move_to_and_clear_screen() {
    assert_eq!(move_to(3, 7), "\x1b[3;7H");
    assert_eq!(clear_screen(), "\x1b[2J");
}

fn style(fg: &'static str, bg: &'static str) -> Style {
    Style {
        fg: Cow::Borrowed(fg),
        bg: Cow::Borrowed(bg),
        ..Style::default()
    }
}

#[test]
fn style_sequences() {
    let plain = || style("default", "default");
    let all = Style {
        bold: true,
        italics: true,
        underscore: true,
        blink: true,
        reverse: true,
        strikethrough: true,
        ..style("red", "default")
    };
    let cases = [
        (plain(), ANSI_RESET),
        (style("red", "default"), "\x1b[0;31m"),
        (style("default", "blue"), "\x1b[0;44m"),
        (
            Style {
                bold: true,
                ..style("brightcyan", "black")
            },
            "\x1b[0;1;96;40m",
        ),
        (
            Style {
                underscore: true,
                blink: true,
                ..plain()
            },
            "\x1b[0;4;5m",
        ),
        // Reverse is SGR 7, the colors left in place.
        (
            Style {
                reverse: true,
                ..style("red", "blue")
            },
            "\x1b[0;7;31;44m",
        ),
        (
            Style {
                reverse: true,
                ..plain()
            },
            "\x1b[0;7m",
        ),
        (
            Style {
                italics: true,
                ..plain()
            },
            "\x1b[0;3m",
        ),
        (
            Style {
                strikethrough: true,
                ..plain()
            },
            "\x1b[0;9m",
        ),
        (all, "\x1b[0;1;3;4;5;7;9;31m"),
        // pyte's names for yellow, and its spelling of SGR 105.
        (style("brown", "brightbrown"), "\x1b[0;33;103m"),
        (style("brightbrown", "brown"), "\x1b[0;93;43m"),
        (style("default", "bfightmagenta"), "\x1b[0;105m"),
        // Only as a background: pyte never misspells the foreground.
        (style("bfightmagenta", "default"), ANSI_RESET),
        // pyte hex colors become truecolor operands.
        (style("ff8000", "default"), "\x1b[0;38;2;255;128;0m"),
        (style("default", "0000FF"), "\x1b[0;48;2;0;0;255m"),
        // Unknown names emit nothing.
        (style("chartreuse-ish", "default"), ANSI_RESET),
        (style("zzzzzz", "default"), ANSI_RESET),
        (style("ff80001", "ééé"), ANSI_RESET),
    ];
    for (style, want) in cases {
        assert_eq!(style_to_sgr(&style), want, "{style:?}");
    }
}

#[test]
fn feed_and_render_lines() {
    let mut b = AnsiBuffer::new(10, 3);
    b.feed(b"\x1b[31mAB\x1b[0mC");
    b.feed(b"");
    let lines = b.render_lines(10, 3);
    assert_eq!(lines.len(), 3);
    assert!(lines[0].starts_with("\x1b[0;31mAB\x1b[0mC"), "{lines:?}");
    assert!(lines[0].ends_with(ANSI_RESET), "{lines:?}");

    // CP437 high bytes decode to box drawing.
    let mut b = AnsiBuffer::new(10, 2);
    b.feed(&[0xc9, 0xcd]);
    assert!(b.render_lines(10, 2)[0].contains("╔═"));
    assert_eq!(b.screen().columns(), 10);
}

#[test]
fn reset_and_resize() {
    let mut b = AnsiBuffer::new(10, 2);
    b.feed(b"xyz");
    b.reset();
    assert!(!b.render_lines(10, 1)[0].contains("xyz"));
    b.resize(5, 1);
    assert_eq!((b.screen().columns(), b.screen().lines()), (5, 1));
    assert_eq!(b.render_lines(5, 1).len(), 1);
}

#[test]
fn style_runs() {
    let mut b = AnsiBuffer::new(6, 1);
    b.feed(b"\x1b[1;33mAA\x1b[0mBB");
    assert_eq!(b.render_lines(6, 1), ["\x1b[0;1;33mAA\x1b[0mBB  \x1b[0m"]);
}

#[test]
fn sizes_are_bounded() {
    let b = AnsiBuffer::new(2, 1);
    assert_eq!(b.render_lines(5, -1).len(), 0);
    assert_eq!(b.render_lines(-1, 1), [ANSI_RESET]);
    assert_eq!(b.render_lines(0, i64::MAX).len(), 2048);
    assert_eq!(b.render_lines(i64::MAX, 1)[0].len(), 2048 + 8);
    // Past the screen the cells are blank.
    assert_eq!(b.render_lines(3, 2), ["\x1b[0m   \x1b[0m"; 2]);
}

/// `TerminalEmulator(6, 2)` fed these bytes, recorded from Python: an unset
/// cell is not reversed, although DECSCNM shows it so.
#[test]
fn unset_cells_ignore_screen_reverse() {
    for stream in [&b"\x1b[?5hab"[..], b"ab\x1b[?5h"] {
        let mut b = AnsiBuffer::new(6, 2);
        b.feed(stream);
        assert_eq!(
            b.render_lines(6, 2),
            ["\x1b[0;7mab\x1b[0m    \x1b[0m", "\x1b[0m      \x1b[0m"]
        );
    }
}

#[test]
fn empty_colors_are_the_default() {
    let cell = Char {
        fg: Cow::Borrowed(""),
        bg: Cow::Borrowed(""),
        ..Char::default()
    };
    assert_eq!(cell_style(&cell), Style::default());
}

#[test]
fn a_wide_character_is_drawn_once() {
    let mut s = Screen::new(4, 1);
    Stream::new().feed(&mut s, "你");
    assert_eq!(render_screen_lines(&s, 4, 1), ["\x1b[0m你  \x1b[0m"]);
}
