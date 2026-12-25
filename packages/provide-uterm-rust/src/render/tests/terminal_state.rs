// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

use std::borrow::Cow;

use crate::render::terminal_state::cursor_placement;
use crate::render::*;
use crate::vt::{Char, Screen, Stream};

/// A screen fed as a UTF-8 session's is: designations and SO/SI honoured.
fn charset_screen(cols: i64, rows: i64, text: &str) -> Screen {
    let mut screen = Screen::new(cols, rows);
    let mut stream = Stream::new();
    stream.use_utf8 = false;
    stream.feed(&mut screen, text);
    screen
}

#[test]
fn suffix_restores_charsets() {
    let suffix = |text: &str| screen_state_suffix(&charset_screen(20, 3, text), true);
    assert!(suffix("\x1b)0\x0eqqq\x1b(0x").contains("\x1b(0\x1b)0\x0e"));
    // The power-on sets send nothing.
    let fresh = suffix("");
    assert!(
        !fresh.contains("\x1b(") && !fresh.contains("\x1b)"),
        "{fresh:?}"
    );
    // A designation matching the power-on sets is still sent.
    let mut designated = charset_screen(20, 3, "\x1b(B\x1b)0\x0eqq\x0f");
    assert!(screen_state_suffix(&designated, true).contains("\x1b(B\x1b)0\x1b[0m"));
    designated.reset();
    assert!(!screen_state_suffix(&designated, true).contains("\x1b)"));
    assert!(suffix("\x1b)B").contains("\x1b(B\x1b)B"));
    for code in ["B", "0", "U", "V"] {
        let designations = format!("\x1b({code}\x1b){code}");
        assert!(suffix(&designations).contains(&designations), "{code}");
    }
    // A stream that ignores designations has none to restore.
    let ignored = screen_state_suffix(&charset_screen(20, 3, "\x1b)B\x0e"), false);
    assert!(!ignored.contains("\x1b)"), "{ignored:?}");
}

#[test]
fn suffix_redraws_a_wide_character_for_the_deferred_wrap() {
    let s = charset_screen(20, 3, "\x1b[1;19H中");
    assert_eq!((s.cursor().x, s.cursor().y), (20, 0));
    assert!(screen_state_suffix(&s, true).contains("\x1b[1;19H\x1b[0m中"));
}

#[test]
fn pen() {
    assert_eq!(pen_sgr(&Char::default()), "\x1b[0m");
    let attrs = Char {
        fg: Cow::Borrowed("brown"),
        bg: Cow::Borrowed("brightbrown"),
        italics: true,
        strikethrough: true,
        ..Char::default()
    };
    assert_eq!(pen_sgr(&attrs), "\x1b[0;3;9;33;103m");
}

#[test]
fn prefix_enters_the_alternate_screen() {
    assert_eq!(screen_state_prefix(&charset_screen(20, 3, "")), "");
    assert_eq!(
        screen_state_prefix(&charset_screen(20, 3, "\x1b[?47h\x1b[?1049h")),
        "\x1b[?47h\x1b[?1049h\x1b[H"
    );
}

#[test]
fn suffix_cases() {
    let fresh = "\x1b[r\x1b[?6l\x1b[?7h\x1b[4l\x1b[1;1H\x1b[20l\x1b[?1l\x1b[0m\x1b[?25h";
    let cases = [
        ("a fresh screen", "", fresh),
        ("a whole-screen region is none", "\x1b[1;5r", fresh),
        ("region and origin", "\x1b[2;4r\x1b[?6h\x1b[2;3H", "\x1b[2;4r\x1b[?6h\x1b[?7h\x1b[4l\x1b[2;3H\x1b[20l\x1b[?1l\x1b[0m\x1b[?25h"),
        ("origin without a region", "\x1b[?6h\x1b[2;3H", "\x1b[r\x1b[?6h\x1b[?7h\x1b[4l\x1b[2;3H\x1b[20l\x1b[?1l\x1b[0m\x1b[?25h"),
        ("region without origin", "\x1b[2;4r\x1b[3;3H", "\x1b[2;4r\x1b[?6l\x1b[?7h\x1b[4l\x1b[3;3H\x1b[20l\x1b[?1l\x1b[0m\x1b[?25h"),
        ("deferred wrap", "\x1b[1;9H\x1b[31mab", "\x1b[r\x1b[?6l\x1b[?7h\x1b[4l\x1b[1;10H\x1b[0;31mb\x1b[20l\x1b[?1l\x1b[0;31m\x1b[?25h"),
        ("modes", "\x1b[?7l\x1b[4h\x1b[20h\x1b[?1h\x1b[?1005h\x1b[?1015h\x1b[?25l", "\x1b[r\x1b[?6l\x1b[?7h\x1b[4l\x1b[1;1H\x1b[?7l\x1b[4h\x1b[20h\x1b[?1h\x1b[?1005h\x1b[?1015h\x1b[0m\x1b[?25l"),
    ];
    for (name, stream, want) in cases {
        let got = screen_state_suffix(&charset_screen(10, 5, stream), false);
        assert_eq!(got, want, "{name}");
    }
}

#[test]
fn a_wide_character_writes_nothing_for_its_second_cell() {
    let s = charset_screen(6, 1, "中a");
    assert_eq!(render_screen_lines(&s, 6, 1), ["\x1b[0m中a   \x1b[0m"]);
}

/// Deleting a wide character's first half leaves its second cell empty. Of two
/// such cells in the last two columns the first is recreated and the second,
/// with no cell left of it to recreate it from, left blank.
#[test]
fn a_lost_first_half_with_no_cell_left_of_it_is_left_blank() {
    let s = charset_screen(4, 1, "a中\x1b[1;2Hb\x1b[1;3H\x1b[@\x1b[1;2H中\x1b[1;2Hc");
    assert_eq!(
        render_screen_lines(&s, 4, 1),
        ["\x1b[0mac\u{3000}\x1b[3G\x1b[P\x1b[C\x1b[0m"]
    );
    let one = charset_screen(2, 1, "中\x1b[1;1H\x1b[P");
    assert_eq!(render_screen_lines(&one, 1, 1), ["\x1b[0m"]);
}

/// A resize can leave the cursor deferred past the last column over empty
/// second halves; the cell redrawn there is drawn as a blank.
#[test]
fn cursor_placement_draws_an_empty_cell_as_a_blank() {
    let mut s = charset_screen(4, 1, "中中\x1b[1;1H\x1b[P\x1b[1;2H\x1b[P\x1b[1;3H");
    s.resize(1, 2);
    assert_eq!(cursor_placement(&s, 1), "\x1b[1;1H\x1b[0m ");
    // One column: no cell left of it, and no neighbouring row.
    let mut s = charset_screen(2, 1, "中\x1b[1;1H\x1b[P\x1b[1;2H");
    s.resize(1, 1);
    assert_eq!(cursor_placement(&s, 1), "\x1b[1;1H\x1b[0m ");
}
