// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Typed characters through the line editor: no panic, cursor and length stay
//! in bounds.

#![no_main]

use libfuzzer_sys::fuzz_target;
use provide_uterm::lineeditor::LineEditor;

fuzz_target!(|input: (u8, bool, &str)| {
    let (max, masked, keys) = input;
    let Ok(mut editor) = LineEditor::new(usize::from(max), masked, None) else {
        return;
    };
    for key in keys.chars() {
        assert!(editor.process_char(key).is_ok());
        let length = editor.buffer().chars().count();
        assert!(editor.cursor_pos() <= length && length <= editor.max_length());
    }
});
