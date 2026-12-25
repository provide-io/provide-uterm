// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Session output through the emulator: no panic, the snapshot keeps to its
//! size and bounds, and a decoder split changes no text.
//!
//! The first four bytes are the size, the encoding, and where to split the
//! rest, the output, into two reads. The size is swapped halfway.

#![no_main]

use libfuzzer_sys::fuzz_target;
use provide_uterm::emulator::{EmulatorOptions, Encoding, TerminalEmulator, RAW_TAIL_CHARS};

fn check(emulator: &mut TerminalEmulator, resized: bool) {
    let snapshot = emulator.get_snapshot();
    let lines = i64::from(emulator.rows());
    assert_eq!(snapshot.screen.split('\n').count(), lines as usize);
    assert!(snapshot.cursor.x >= 0 && snapshot.cursor.y >= 0);
    if !resized {
        // A resize leaves the cursor where it was, as in pyte.
        assert!(snapshot.cursor.y < lines);
        assert!(snapshot.cursor.x <= emulator.screen().columns());
    }
    assert!(snapshot.raw_tail.chars().count() <= RAW_TAIL_CHARS);
    assert_eq!(snapshot.screen_hash.len(), 64);
    assert!(emulator.ansi_screen().ends_with(['h', 'l']));
}

fuzz_target!(|data: &[u8]| {
    let [cols, rows, encoding, split, output @ ..] = data else {
        return;
    };
    let (cols, rows) = (u32::from(cols % 100) + 1, u32::from(rows % 40) + 1);
    let new = || {
        TerminalEmulator::new(EmulatorOptions {
            cols,
            rows,
            encoding: [Encoding::Cp437, Encoding::Utf8][usize::from(encoding % 2)],
            ..EmulatorOptions::default()
        })
        .unwrap()
    };
    let (first, second) = output.split_at(output.len() * usize::from(*split) / 255);

    let mut whole = new();
    whole.process(output);
    let mut emulator = new();
    emulator.process(first);
    check(&mut emulator, false);
    emulator.resize(rows, cols).unwrap();
    emulator.process(second);
    assert_eq!(emulator.raw_tail(), whole.raw_tail());
    check(&mut emulator, true);
    emulator.reset();
    check(&mut emulator, false);
});
