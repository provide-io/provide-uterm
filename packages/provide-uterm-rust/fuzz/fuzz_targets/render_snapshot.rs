// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Terminal output rendered as a snapshot: no panic at any size, one line per
//! row, and a second viewer painted from a plain-text snapshot shows it.
//!
//! The first two bytes are the size, the rest is the output.

#![no_main]

use libfuzzer_sys::fuzz_target;
use provide_uterm::render::{render_screen_lines, screen_state_prefix, screen_state_suffix};
use provide_uterm::vt::{Screen, Stream};

fuzz_target!(|data: &[u8]| {
    let [columns, lines, output @ ..] = data else {
        return;
    };
    let (columns, lines) = (i64::from(columns % 100), i64::from(lines % 40));
    let feed = |text: &str| {
        let mut screen = Screen::new(columns, lines);
        let mut stream = Stream::new();
        stream.use_utf8 = false;
        stream.feed(&mut screen, text);
        screen
    };
    let snapshot = |s: &Screen| {
        let rows = render_screen_lines(s, s.columns(), s.lines());
        assert_eq!(i64::try_from(rows.len()), Ok(s.lines()));
        assert!(rows.iter().all(|row| row.ends_with("\x1b[0m")));
        screen_state_prefix(s) + &rows.join("\r\n") + &screen_state_suffix(s, true)
    };

    let text = String::from_utf8_lossy(output);
    let mut live = feed(&text);
    let painted = snapshot(&live);
    let mut viewer = feed(&painted);
    // Halves of wide characters and lone marks can leave cells no terminal
    // can be made to draw.
    if text.is_ascii() {
        assert_eq!(viewer.display(), live.display());
        assert_eq!(viewer.cursor(), live.cursor());
        assert_eq!(viewer.margins(), live.margins());
        assert_eq!(viewer.charsets(), live.charsets());
    }
});
