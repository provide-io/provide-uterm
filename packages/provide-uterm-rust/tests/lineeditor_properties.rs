// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Properties of the line editor's state machine.

use proptest::prelude::*;
use provide_uterm::lineeditor::LineEditor;

fn keys() -> impl Strategy<Value = Vec<char>> {
    let control = prop::sample::select(
        "\x01\x02\x05\x06\x08\x0b\x15\x17\x7f\r\n "
            .chars()
            .collect::<Vec<_>>(),
    );
    prop::collection::vec(prop_oneof![control, any::<char>()], 0..200)
}

proptest! {
    #[test]
    fn cursor_and_length_stay_in_bounds(keys in keys(), max in 0usize..16, masked: bool) {
        let mut editor = LineEditor::new(max, masked, None).unwrap();
        for key in keys {
            let line = editor.process_char(key).unwrap();
            let length = editor.buffer().chars().count();
            prop_assert!(editor.cursor_pos() <= length);
            prop_assert!(length <= editor.max_length());
            prop_assert_eq!(line.is_some(), key == '\r' || key == '\n');
        }
    }

    #[test]
    fn typed_text_comes_back(text in "[a-zA-Z0-9 é中]{0,40}") {
        let mut editor = LineEditor::new(64, false, None).unwrap();
        for key in text.chars() {
            editor.process_char(key).unwrap();
        }
        prop_assert_eq!(editor.process_char('\r').unwrap(), Some(text));
    }
}
