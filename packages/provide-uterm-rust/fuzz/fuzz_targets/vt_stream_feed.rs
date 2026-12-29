// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Terminal output through `vt::Stream` onto a screen: no panic, the cursor
//! and the display stay within the screen, and a chunk boundary before a
//! control character changes nothing.
//!
//! The first four bytes are the size, whether the stream is in UTF-8 mode, and
//! which control characters to cut at; the rest is the output.

#![no_main]

use libfuzzer_sys::fuzz_target;
use provide_uterm::vt::{Screen, Stream};

fn check(s: &mut Screen) -> Vec<String> {
    let (x, y) = (s.cursor().x, s.cursor().y);
    assert!((0..=s.columns()).contains(&x), "column {x}");
    assert!((0..s.lines()).contains(&y), "line {y}");
    let display = s.display();
    assert_eq!(i64::try_from(display.len()), Ok(s.lines()));
    display
}

fuzz_target!(|data: &[u8]| {
    let [columns, lines, use_utf8, cut_every, output @ ..] = data else {
        return;
    };
    let text = String::from_utf8_lossy(output);
    let (columns, lines) = (i64::from(*columns), i64::from(lines % 64));
    let new = || {
        let mut stream = Stream::new();
        stream.use_utf8 = use_utf8 % 2 == 0;
        (Screen::new(columns, lines), stream)
    };

    let (mut whole, mut stream) = new();
    stream.feed(&mut whole, &text);

    // Cut before every n-th control character. A cut inside plain text may
    // show: an unprintable character abandons the rest of its run, as in pyte.
    let (mut chunked, mut stream) = new();
    let every = usize::from(*cut_every).max(1);
    let controls = text
        .match_indices(['\0', '\x07', '\x08', '\t', '\n', '\r', '\x1b', '\u{9b}'])
        .map(|(at, _)| at);
    let mut from = 0;
    for at in controls.step_by(every) {
        stream.feed(&mut chunked, &text[from..at]);
        from = at;
    }
    stream.feed(&mut chunked, &text[from..]);

    assert_eq!(whole.cursor(), chunked.cursor());
    assert_eq!(whole.modes(), chunked.modes());
    assert_eq!(whole.margins(), chunked.margins());
    assert_eq!(whole.title(), chunked.title());
    assert_eq!(whole.buffer().rows(), chunked.buffer().rows());
    assert_eq!(check(&mut whole), check(&mut chunked));
});
