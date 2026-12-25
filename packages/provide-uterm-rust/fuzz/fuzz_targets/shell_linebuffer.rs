// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Keystrokes through the line editor: no panic, lines keep to the cap and hold
//! no control character, and nothing is echoed that starts an escape sequence.
//!
//! The first byte is the cap, the rest the keystrokes.

#![no_main]

use libfuzzer_sys::fuzz_target;
use provide_uterm::shell::LineBuffer;

fuzz_target!(|data: &[u8]| {
    let [cap, keys @ ..] = data else {
        return;
    };
    let cap = usize::from(*cap) + 1;
    let mut buffer = LineBuffer::with_max_line(cap).unwrap();
    for keys in String::from_utf8_lossy(keys).split_inclusive('\r') {
        buffer.feed(keys);
        assert!(!buffer.take_echo().contains('\x1b'));
        let current = buffer.current_line().to_owned();
        for line in buffer.take_completed().into_iter().chain([current]) {
            assert!(line.chars().count() <= cap);
            let control = |c: char| c < ' ' && c != '\t';
            assert!(line == "\x03" || line == "\x04" || !line.contains(control));
        }
    }
});
