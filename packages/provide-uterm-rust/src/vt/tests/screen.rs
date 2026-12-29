// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Cursor, tab stops, modes, charsets, reports and accessors (Go
//! `screen_test.go`, `bell_cover_test.go`, `terminal_state_accessors_test.go`).

use std::sync::{Arc, Mutex};

use super::{feed, feed_new, feed_sized, want_cursor, want_line};
use crate::vt::{Margins, Screen, Stream, DECAWM, DECOM, DECSCNM, DECTCEM, IRM, MAX_DIMENSION};

/// A fresh 80x24 screen fed `data` with charset selection honored.
fn feed_charsets(data: &str) -> Screen {
    let mut screen = Screen::new(80, 24);
    let mut stream = Stream::new();
    stream.use_utf8 = false;
    stream.feed(&mut screen, data);
    screen
}

#[test]
fn degenerate_and_reset_margins() {
    // Regions narrower than 2 are ignored.
    assert_eq!(feed_new("\x1b[7;7r").margins(), None);
    assert_eq!(feed_new("\x1b[5;15r\x1b[r").margins(), None);

    // An empty top parameter arrives as an explicit 0, which clamps to the
    // first line.
    let s = feed_new("\x1b[5;15r\x1b[;10r");
    assert_eq!(s.margins(), Some(Margins { top: 0, bottom: 9 }));

    // Direct API with only a top argument keeps the current bottom.
    let mut s = feed_new("\x1b[5;15r");
    s.set_margins(&[3]);
    assert_eq!(s.margins(), Some(Margins { top: 2, bottom: 14 }));
}

#[test]
fn tab_stops() {
    let mut s = feed_new("\t");
    want_cursor(&s, 8, 0);
    feed(&mut s, "\t\t");
    want_cursor(&s, 24, 0);

    // HTS adds a stop; TBC 0 clears at the cursor; TBC 3 clears all.
    want_cursor(&feed_new("\x1b[5G\x1bH\r\t"), 4, 0);
    want_cursor(&feed_new("\x1b[9G\x1b[g\r\t"), 16, 0);
    want_cursor(&feed_new("\x1b[3g\r\t"), 79, 0);

    assert_eq!(
        feed_new("").tab_stops(),
        [8, 16, 24, 32, 40, 48, 56, 64, 72]
    );
}

#[test]
fn origin_mode_addressing() {
    // CUP is relative to the top margin.
    let mut s = feed_new("\x1b[5;15r\x1b[?6h\x1b[3;4H");
    want_cursor(&s, 3, 6);

    // Addressing outside the region is refused entirely.
    feed(&mut s, "\x1b[30;7H");
    want_cursor(&s, 3, 6);

    // VPA offsets by the top margin, and defaults to line 1.
    feed(&mut s, "\x1b[2d");
    want_cursor(&s, 3, 5);
    feed(&mut s, "\x1b[d");
    want_cursor(&s, 3, 4);

    // Resetting DECOM homes the cursor and restores absolute addressing.
    feed(&mut s, "\x1b[?6l\x1b[2;2H");
    want_cursor(&s, 1, 1);
}

#[test]
fn save_and_restore_cursor() {
    let s = feed_new("\x1b[10;10H\x1b[1;31m\x1b7\x1b[H\x1b[0m\x1b8");
    want_cursor(&s, 9, 9);
    assert!(s.cursor().attrs.bold);
    assert_eq!(s.cursor().attrs.fg, "red");

    // Empty stack: home.
    want_cursor(&feed_new("\x1b[10;10H\x1b8"), 0, 0);

    // Savepoints survive RIS (pyte quirk).
    want_cursor(&feed_new("\x1b[5;5H\x1b7\x1bc\x1b8"), 4, 4);

    // A savepoint taken with DECOM set re-enables it on restore.
    let s = feed_new("\x1b[5;15r\x1b[?6h\x1b7\x1b[?6l\x1b8");
    assert!(s.modes().contains(&DECOM));
}

#[test]
fn column_mode() {
    let mut s = feed_new("AB\x1b[?3h");
    assert_eq!(s.columns(), 132);
    assert_eq!(s.display()[0], " ".repeat(132)); // Screen erased.
    want_cursor(&s, 0, 0);

    feed(&mut s, "\x1b[?3l");
    assert_eq!(s.columns(), 80);
}

#[test]
fn dec_special_graphics() {
    // In UTF-8 mode, designation and shifts are ignored.
    want_line(&mut feed_new("\x1b(0lqk\x0eab\x0f"), 0, "lqkab");

    want_line(&mut feed_charsets("\x1b(0lqk\x1b(Bab"), 0, "┌─┐ab");
    // G1 via SO/SI.
    want_line(&mut feed_charsets("\x1b)0A\x0eq\x0fB"), 0, "A─B");
    // Unknown designators are ignored.
    want_line(&mut feed_charsets("\x1b(Zq"), 0, "q");
}

#[test]
fn modes_and_charset_accessors() {
    let s = Screen::new(10, 3);
    assert!(s.has_mode(DECAWM) && !s.has_mode(IRM));
    assert_eq!(s.charsets(), ("B", "0", false));
    assert!(!s.charsets_designated());

    let s = feed_charsets("\x1b(U\x1b)V\x0e\x1b[4h");
    assert!(s.has_mode(IRM));
    assert_eq!(s.charsets(), ("U", "V", true));
    assert!(s.charsets_designated());
}

#[test]
fn resize_clipping() {
    // Shrinking lines drops from the top.
    let mut s = feed_sized(80, 4, "L0\r\nL1\r\nL2\r\nL3");
    s.resize(2, 0);
    assert_eq!(s.lines(), 2);
    want_line(&mut s, 0, "L2");
    want_line(&mut s, 1, "L3");

    // Shrinking columns clips at the right; growing restores blanks.
    let mut s = feed_sized(10, 2, "0123456789");
    s.resize(0, 4);
    assert_eq!(s.display()[0], "0123");
    s.resize(0, 8);
    assert_eq!(s.display()[0], "0123    ");

    // An identical size is a noop; margins reset otherwise.
    let mut s = feed_sized(10, 5, "\x1b[2;4r");
    s.resize(5, 10);
    assert!(s.margins().is_some());
    s.resize(4, 10);
    assert!(s.margins().is_none());
}

#[test]
fn screen_wide_reverse_video() {
    let mut s = feed_new("AB\x1b[?5h");
    assert!(s.default_char().reverse);
    assert!(s.at(0, 0).reverse, "existing cells");
    assert!(s.at(5, 5).reverse, "unset cells");
    assert!(s.modes().contains(&DECSCNM));

    feed(&mut s, "\x1b[?5l");
    assert!(!s.at(0, 0).reverse && !s.default_char().reverse);
}

#[test]
fn cursor_visibility() {
    let mut s = feed_new("\x1b[?25l");
    assert!(s.cursor().hidden);
    feed(&mut s, "\x1b[?25h");
    assert!(!s.cursor().hidden);
}

#[test]
fn device_attributes_and_status_reports() {
    let got = Arc::new(Mutex::new(Vec::new()));
    let sink = Arc::clone(&got);
    let mut s = Screen::new(80, 24);
    s.write_process_input = Some(Box::new(move |data| {
        sink.lock().unwrap().push(data.to_owned());
    }));

    feed(&mut s, "\x1b[c\x1b[?1c\x1b[5n\x1b[10;20H\x1b[6n\x1b[7n");
    assert_eq!(*got.lock().unwrap(), ["\x1b[?6c", "\x1b[0n", "\x1b[10;20R"]);

    // DSR 6 under DECOM reports margin-relative coordinates.
    got.lock().unwrap().clear();
    feed(&mut s, "\x1b[5;15r\x1b[?6h\x1b[3;4H\x1b[6n");
    assert_eq!(*got.lock().unwrap(), ["\x1b[3;4R"]);

    // Without a sink, reports are silently dropped.
    want_cursor(&feed_new("\x1b[c\x1b[6n"), 0, 0);
}

#[test]
fn buffer_view_accessors() {
    let s = feed_new("AB\x1b[3;1HZ");
    let view = s.buffer();
    assert_eq!(view.at(0, 1).data, "B");
    assert_eq!(view.rows(), [0, 2]);
    assert_eq!(view.stored_columns(0), [0, 1]);
    assert_eq!(view.stored_columns(7).len(), 0);
}

#[test]
fn title_and_reset() {
    let mut s = feed_new("\x1b]0;my title\x07junk\x1b[5;15r\x1b[?5h");
    assert_eq!((s.title(), s.icon_name()), ("my title", "my title"));
    s.reset();
    assert_eq!((s.title(), s.icon_name()), ("", ""));
    assert!(s.margins().is_none());
    assert_eq!(s.modes(), [DECAWM, DECTCEM]);
    want_line(&mut s, 0, "");
}

#[test]
fn bell_is_a_noop() {
    let mut s = feed_new("a\x07b");
    want_line(&mut s, 0, "ab");
    s.bell();
    want_cursor(&s, 2, 0);
}

/// Sizes no terminal has are clamped; 0 still means "keep" to a resize.
#[test]
fn dimensions_are_clamped() {
    for (n, want) in [(i64::MIN, 1), (0, 1), (1, 1), (i64::MAX, MAX_DIMENSION)] {
        let s = Screen::new(n, n);
        assert_eq!((s.columns(), s.lines()), (want, want), "new({n})");
        assert_eq!((s.cursor().x, s.cursor().y), (0, 0));
    }
    let mut s = Screen::new(10, 5);
    s.resize(-1, i64::MAX);
    assert_eq!((s.columns(), s.lines()), (MAX_DIMENSION, 1));
    s.resize(0, 0);
    assert_eq!((s.columns(), s.lines()), (MAX_DIMENSION, 1));
}

/// A full savepoint stack forgets its oldest entries, not its newest.
#[test]
fn savepoints_are_bounded() {
    let mut s = feed_new(&format!("\x1b[9;9H{}", "\x1b7".repeat(5_000)));
    feed(&mut s, "\x1b[3;3H\x1b7\x1b[H\x1b8");
    want_cursor(&s, 2, 2);
    feed(&mut s, &"\x1b8".repeat(1023));
    want_cursor(&s, 8, 8);
    feed(&mut s, "\x1b8"); // Empty: home.
    want_cursor(&s, 0, 0);
}
