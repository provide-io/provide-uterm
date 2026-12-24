// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Replays the `CPython` line-editor corpus committed by the `TypeScript` port.

// Helpers outside `#[test]` functions assert by panicking, as tests do.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::sync::{Arc, Mutex};

use provide_uterm::lineeditor::{LineEditor, WriteFn};
use serde_json::Value;

const GOLDEN: &str = concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../provide-uterm-ts/testdata/line_editor_golden.json"
);

fn only_char(value: &Value) -> char {
    let mut chars = value.as_str().unwrap().chars();
    let first = chars.next().unwrap();
    assert!(chars.next().is_none(), "multi-character input {value}");
    first
}

#[test]
fn replays_python_corpus() {
    let doc: Value = serde_json::from_str(&std::fs::read_to_string(GOLDEN).unwrap()).unwrap();
    let cases = doc["cases"].as_array().unwrap();
    assert_eq!(cases.len(), 38);
    for case in cases {
        let out = Arc::new(Mutex::new(String::new()));
        let sink = Arc::clone(&out);
        let write: WriteFn = Box::new(move |text: &str| {
            sink.lock().unwrap().push_str(text);
            Ok(())
        });
        let mut editor = LineEditor::new(
            usize::try_from(case["max_length"].as_u64().unwrap()).unwrap(),
            case["password_mode"].as_bool().unwrap(),
            Some(write),
        )
        .unwrap();
        for (input, step) in case["chars"]
            .as_array()
            .unwrap()
            .iter()
            .zip(case["steps"].as_array().unwrap())
        {
            let line = editor.process_char(only_char(input)).unwrap();
            let name = &case["name"];
            assert_eq!(line.as_deref(), step["line"].as_str(), "{name} {step}");
            assert_eq!(
                std::mem::take(&mut *out.lock().unwrap()),
                step["emitted"].as_str().unwrap(),
                "{name} {step}"
            );
            assert_eq!(
                editor.buffer(),
                step["buffer"].as_str().unwrap(),
                "{name} {step}"
            );
            assert_eq!(
                editor.cursor_pos() as u64,
                step["cursor"].as_u64().unwrap(),
                "{name} {step}"
            );
        }
    }
    let mut silent = LineEditor::new(80, false, None).unwrap();
    for c in "ab".chars() {
        silent.process_char(c).unwrap();
    }
    assert_eq!(
        silent.buffer(),
        doc["silent_mode"]["buffer"].as_str().unwrap()
    );
    assert_eq!(
        silent.cursor_pos() as u64,
        doc["silent_mode"]["cursor"].as_u64().unwrap()
    );
}
