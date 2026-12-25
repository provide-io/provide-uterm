// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! The parser (Go `stream_test.go`).

use super::{feed_new, want_cursor, want_line};
use crate::vt::{Screen, Stream};

/// The text and foreground of the first cell after feeding `data`.
fn first_cell(data: &str) -> (String, String) {
    let cell = feed_new(data).at(0, 0);
    (cell.data, cell.fg.into_owned())
}

fn cell(data: &str, fg: &str) -> (String, String) {
    (data.to_owned(), fg.to_owned())
}

#[test]
fn csi_parameter_parsing() {
    // Parameters cap at 9999, and long digit strings do not overflow.
    want_cursor(&feed_new("\x1b[99999G"), 79, 0);
    want_cursor(&feed_new("\x1b[123456789012345678901234567890G"), 79, 0);
    // Leading zeros are fine; empty parameters default to 0.
    want_cursor(&feed_new("\x1b[00005GX"), 5, 0);
    want_cursor(&feed_new("\x1b[;5H"), 4, 0);
}

#[test]
fn csi_aborts() {
    // CAN and SUB abort the sequence; the would-be final byte is plain text.
    assert_eq!(first_cell("\x1b[31\x18mA"), cell("m", "default"));
    assert_eq!(feed_new("\x1b[31\x18mA").at(0, 1).data, "A");
    assert_eq!(first_cell("\x1b[31\x1amA"), cell("m", "default"));
}

#[test]
fn control_characters_execute_inside_csi() {
    want_cursor(&feed_new("ab\x1b[\x08X"), 1, 0);
    want_cursor(&feed_new("ab\x1b[\n5G"), 4, 1);
}

#[test]
fn csi_ignored_characters() {
    // SP and > are swallowed; the sequence still finishes.
    want_cursor(&feed_new("\x1b[ 5G"), 4, 0);
    // $ skips exactly one following character.
    assert_eq!(feed_new("\x1b[1$qX").at(0, 0).data, "X");
    // Unknown finals are ignored.
    assert_eq!(feed_new("\x1b[5zX").at(0, 0).data, "X");
}

#[test]
fn c1_entries() {
    assert_eq!(first_cell("\u{9b}31mX"), cell("X", "red"));
    assert_eq!(feed_new("\u{9d}2;via c1\x07").title(), "via c1");
}

#[test]
fn osc_commands() {
    for (input, title, icon) in [
        ("\x1b]2;term title\x07", "term title", ""),
        ("\x1b]2;st term\x1b\\", "st term", ""),
        ("\x1b]2;c1 st\u{9c}", "c1 st", ""),
        ("\x1b]1;icon\x07", "", "icon"),
        ("\x1b]0;both\x07", "both", "both"),
        ("\x1b]9;other\x07", "", ""),
        // ESC followed by a non-terminator is collected verbatim.
        ("\x1b]2;a\x1bqb\x07", "a\x1bqb", ""),
        // The first parameter code point is dropped unconditionally.
        ("\x1b]2title\x07", "itle", ""),
        ("\x1b]2;\x07", "", ""),
        ("\x1b]2\x07", "", ""),
    ] {
        let s = feed_new(input);
        assert_eq!((s.title(), s.icon_name()), (title, icon), "{input:?}");
    }

    // OSC R / P (palette) return to ground at once, as in pyte.
    want_line(&mut feed_new("\x1b]R\x1b]PxyzABC"), 0, "xyzABC");
}

#[test]
fn escape_dispatch() {
    // NEL indexes without a carriage return (LNM is reset by default).
    want_cursor(&feed_new("abc\x1bEq"), 4, 1);
    // RIS resets everything.
    assert_eq!(first_cell("\x1b[31mjunk\x1bcX"), cell("X", "default"));
    // Unknown escapes, ESC % and unknown ESC # codes are ignored.
    want_line(&mut feed_new("a\x1bZb"), 0, "ab");
    want_line(&mut feed_new("a\x1b%Gb"), 0, "ab");
    assert_eq!(feed_new("\x1b#3X").at(0, 0).data, "X");
}

#[test]
fn nul_and_del_are_ignored() {
    want_line(&mut feed_new("A\x00B\x7fC"), 0, "ABC");
}

#[test]
fn state_persists_across_feeds() {
    let mut s = Screen::new(80, 24);
    let mut st = Stream::new();
    for chunk in ["\x1b", "[3", "1mX"] {
        st.feed(&mut s, chunk);
    }
    assert_eq!((&*s.at(0, 0).data, &*s.at(0, 0).fg), ("X", "red"));

    st.feed(&mut s, "\x1b]2;sp");
    st.feed(&mut s, "lit\x07");
    assert_eq!(s.title(), "split");
}

#[test]
fn shifts_are_ignored_in_utf8_mode() {
    want_line(&mut feed_new("a\x0eb\x0fc"), 0, "abc");
}

#[test]
fn ground_draws_what_the_fast_path_would() {
    // `feed` never routes plain text through the state machine; the ground
    // state still keeps pyte's defensive draw branch.
    let mut s = Screen::new(80, 24);
    let mut st = Stream::default();
    assert!(st.send(&mut s, 'a'), "must stay at ground");
    assert_eq!(s.at(0, 0).data, "a");
}

#[test]
fn control_character_ends_csi_as_an_unknown_final() {
    want_line(&mut feed_new("ab\x1b[5\x00X"), 0, "abX");
    want_line(&mut feed_new("ab\x1b[5\x1bX"), 0, "abX");
}

/// Recorded from the reference's `TerminalEmulator`. A superscript two, one byte
/// of CP437, is a digit to `str.isdigit` but not a parameter: it ends the
/// sequence unrecognised. `int` refuses text of more than 4,300 digits.
#[test]
fn digits_that_python_cannot_convert() {
    for (input, line, x) in [
        ("\x1b[²mX".to_owned(), "mX", 2),
        ("\x1b[3²1mX".to_owned(), "1mX", 3),
        (format!("\x1b[{}GX", "9".repeat(5000)), "X", 80),
        (format!("\x1b[{}3GX", "0".repeat(5000)), "X", 3),
    ] {
        let mut s = feed_new(&input);
        assert_eq!(s.display()[0].trim(), line);
        assert_eq!((s.cursor().x, s.at(0, 0).fg.as_ref()), (x, "default"));
    }
}

/// What an unterminated or endless sequence collects is bounded.
#[test]
fn collection_is_bounded() {
    let s = feed_new(&format!("\x1b]2;{}\x07A", "é".repeat(200_000)));
    // The separator takes one of the 65,536 bytes, and a character is kept
    // whole or not at all.
    assert_eq!(s.title().chars().count(), 32_767);
    assert_eq!(s.at(0, 0).data, "A", "the terminator is still seen");

    // Parameters within the limit apply, further ones do not.
    let bold = |zeros| format!("\x1b[{}1m", "0;".repeat(zeros));
    assert!(feed_new(&bold(4095)).cursor().attrs.bold);
    assert!(!feed_new(&bold(4096)).cursor().attrs.bold);
}
