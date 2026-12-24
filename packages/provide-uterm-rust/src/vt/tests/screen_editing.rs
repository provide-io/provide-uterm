// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Drawing, scrolling, insertion, deletion and erasure (Go `screen_test.go`).

use std::sync::{Arc, Mutex};

use super::{feed, feed_new, feed_sized, want_cursor, want_line};
use crate::vt::{Margins, Screen};

#[test]
fn draw_and_autowrap() {
    let mut s = feed_new(&"x".repeat(80));
    want_cursor(&s, 80, 0); // Phantom column: past the last cell.
    want_line(&mut s, 0, &"x".repeat(80));

    feed(&mut s, "y");
    want_cursor(&s, 1, 1);
    want_line(&mut s, 1, "y");
}

#[test]
fn draw_without_wrap_overstrikes_the_last_column() {
    let mut s = feed_new(&format!("\x1b[?7l{}AB", "x".repeat(80)));
    want_line(&mut s, 0, &format!("{}B", "x".repeat(79)));
    want_cursor(&s, 80, 0);
    want_line(&mut s, 1, "");
}

#[test]
fn unprintable_character_aborts_the_batch() {
    // \x01 is not special to the stream, so this is one draw batch, which pyte
    // abandons at the unprintable character.
    want_line(&mut feed_new("AB\x01CD"), 0, "AB");
}

#[test]
fn erase_in_line_modes() {
    // An unknown `how` is a noop.
    for (how, want) in [(0, "AB"), (1, "   DEF"), (2, ""), (7, "ABCDEF")] {
        let mut s = feed_new("ABCDEF\x1b[1;3H");
        s.erase_in_line(how, false);
        want_line(&mut s, 0, want);
    }
}

#[test]
fn erase_in_display_modes() {
    for (how, want) in [
        (0, ["A", "", "", ""]),
        (1, ["", "", "C", "D"]),
        (2, ["", "", "", ""]),
        (3, ["", "", "", ""]),
        (9, ["A", "B", "C", "D"]), // Unknown: noop.
    ] {
        let mut s = feed_new("A\r\nB\r\nC\r\nD\x1b[2;1H");
        s.erase_in_display(how);
        for (y, line) in want.iter().enumerate() {
            want_line(&mut s, y, line);
        }
    }
}

#[test]
fn erase_in_display_rewrites_only_stored_cells() {
    let s = feed_new("AB\x1b[41m\x1b[2J");
    assert_eq!(s.at(0, 0).bg, "red");
    assert_eq!(s.at(0, 5).bg, "default");
    assert_eq!(s.at(1, 0).bg, "default");
}

#[test]
fn margins_and_index_scrolling() {
    let s = feed_new("\x1b[5;15r");
    assert_eq!(s.margins(), Some(Margins { top: 4, bottom: 14 }));
    want_cursor(&s, 0, 0);

    let region = "\x1b[2;3r\x1b[1;1HL0\x1b[2;1HL1\x1b[3;1HL2\x1b[4;1HL3";
    // IND at the bottom margin scrolls only the region.
    let mut s = feed_new(&format!("{region}\x1b[3;1H\x1bD"));
    for (y, line) in ["L0", "L2", "", "L3"].iter().enumerate() {
        want_line(&mut s, y, line);
    }
    // RI at the top margin scrolls the region down.
    let mut s = feed_new(&format!("{region}\x1b[2;1H\x1bM"));
    for (y, line) in ["L0", "", "L1", "L3"].iter().enumerate() {
        want_line(&mut s, y, line);
    }

    // Off-margin IND/RI just move the cursor.
    let mut s = feed_new("\x1b[5;15r\x1b[8;1H\x1bD");
    want_cursor(&s, 0, 8);
    feed(&mut s, "\x1bM\x1bM");
    want_cursor(&s, 0, 6);
}

#[test]
fn insert_and_delete_lines() {
    // IL pushes lines down within the region and returns the carriage.
    let mut s = feed_new("A\r\nB\r\nC\x1b[2;5H\x1b[L");
    for (y, line) in ["A", "", "B", "C"].iter().enumerate() {
        want_line(&mut s, y, line);
    }
    want_cursor(&s, 0, 1);

    // DL pulls stored lines up.
    let mut s = feed_new("A\r\nB\r\nC\x1b[1;5H\x1b[M");
    want_line(&mut s, 0, "B");
    want_line(&mut s, 1, "C");
    want_cursor(&s, 0, 0);

    // Outside the scrolling region both are noops.
    let mut s = feed_new("\x1b[5;10r\x1b[12;1HQ\r\x1b[L\x1b[M");
    want_line(&mut s, 11, "Q");

    // pyte quirk: DL leaves the line as it is when the source line was never
    // stored.
    let mut s = feed_new("AAA\x1b[H\x1b[M");
    want_line(&mut s, 0, "AAA");
}

#[test]
fn insert_and_delete_characters() {
    let mut s = feed_new("ABCDEF\r\x1b[3@");
    want_line(&mut s, 0, "   ABCDEF");
    want_cursor(&s, 0, 0);

    want_line(&mut feed_new("ABCDEF\r\x1b[2P"), 0, "CDEF");
    // DCH beyond the line length clears the rest.
    want_line(&mut feed_new("ABCDEF\r\x1b[999P"), 0, "");
}

#[test]
fn erase_characters() {
    let mut s = feed_new("ABCDEF\r\x1b[44m\x1b[3X");
    want_line(&mut s, 0, "   DEF");
    assert_eq!(s.at(0, 1).bg, "blue");
    want_cursor(&s, 0, 0);
}

#[test]
fn alignment_display_preserves_attributes() {
    let mut s = feed_sized(4, 2, "\x1b[31mQ\x1b#8");
    assert_eq!(s.display(), ["EEEE", "EEEE"]);
    assert_eq!(s.at(0, 0).fg, "red");
}

#[test]
fn wide_characters() {
    let mut s = feed_new("你a");
    // The wide character takes two columns, so the text is one short.
    assert_eq!(s.display()[0], format!("你a{}", " ".repeat(77)));
    want_cursor(&s, 3, 0);
    assert_eq!(s.at(0, 1).data, "");

    // At the last column there is no stub, and the cursor lands in the phantom
    // column.
    let s = feed_new(&format!("{}你", " ".repeat(79)));
    want_cursor(&s, 80, 0);
    assert_eq!(s.at(0, 79).data, "你");

    // Orphaned stubs render as nothing (pyte would crash here).
    let mut s = feed_new("你\rA");
    assert_eq!(s.display()[0], format!("A{}", " ".repeat(78)));
}

#[test]
fn combining_characters() {
    want_line(&mut feed_new("e\u{301}x"), 0, "\u{e9}x");

    // At column 0 the mark merges into the last cell of the previous line.
    let s = feed_new("ab\r\n\u{301}");
    assert_eq!(s.at(0, 79).data, " \u{301}");

    // At the origin the mark is dropped.
    want_line(&mut feed_new("\u{301}Z"), 0, "Z");
}

#[test]
fn insert_mode() {
    let mut s = feed_new("ABCDEF\r\x1b[4hXY");
    want_line(&mut s, 0, "XYABCDEF");
    feed(&mut s, "\x1b[4lZ");
    want_line(&mut s, 0, "XYZBCDEF");
}

#[test]
fn line_feed_new_line_mode() {
    let mut s = feed_new("AB\x1b[20hCD\nEF");
    want_line(&mut s, 1, "EF");
    want_cursor(&s, 2, 1);

    want_line(&mut feed_new("AB\nCD"), 1, "  CD");
}

/// The top row goes to `scrolled_off` without its trailing blanks; never on
/// the alternate screen, in a region that starts lower down, or above the
/// bottom row.
#[test]
fn index_hands_the_top_row_to_scrolled_off() {
    let mut s = Screen::new(6, 3);
    let got = Arc::new(Mutex::new(Vec::new()));
    let sink = Arc::clone(&got);
    s.scrolled_off = Some(Box::new(move |line| {
        sink.lock().unwrap().push(line.to_owned());
    }));
    s.draw("ab");
    s.index(); // Above the bottom row: nothing scrolls.
    s.index();
    assert!(got.lock().unwrap().is_empty());
    s.index();
    assert_eq!(*got.lock().unwrap(), ["ab"]);

    s.set_mode(true, &[1049]);
    s.index();
    assert_eq!(got.lock().unwrap().len(), 1, "alternate screen");

    s.reset_mode(true, &[1049]);
    s.set_margins(&[2, 3]);
    s.cursor.y = 2;
    s.index();
    assert_eq!(got.lock().unwrap().len(), 1, "lower region");
}

/// Go's `int` would wrap at these; the port saturates, and takes a negative
/// count for the default of 1.
#[test]
fn extreme_counts_do_not_overflow() {
    let mut s = feed_new("ABC\r");
    s.cursor_down(i64::MAX);
    s.cursor_forward(i64::MAX);
    want_cursor(&s, 79, 23);
    s.cursor_up(i64::MIN);
    s.cursor_back(i64::MIN);
    want_cursor(&s, 78, 22);
    s.cursor_up(i64::MAX);
    s.cursor_back(i64::MAX);
    want_cursor(&s, 0, 0);
    s.insert_characters(i64::MAX);
    s.erase_characters(i64::MAX);
    s.delete_characters(i64::MAX);
    s.insert_lines(i64::MAX);
    s.delete_lines(i64::MAX);
    want_line(&mut s, 0, "");
}

/// A cell stops taking marks once full, rather than renormalizing an ever
/// longer text for each.
#[test]
fn marks_on_one_cell_are_bounded() {
    let mut s = feed_new(&format!("x{}y", "\u{316}".repeat(100_000)));
    assert_eq!(s.at(0, 0).data, format!("x{}", "\u{316}".repeat(128)));
    assert_eq!(s.display()[0].chars().count(), 80 + 128);
    assert_eq!(s.at(0, 1).data, "y");
}
