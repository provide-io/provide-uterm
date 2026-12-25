// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Replays the emulator streams of the shared differential fuzz corpus
//! (`conformance/fuzz/ansi_emulator_fuzz.json`) against `vt`.
//!
//! Only what `vt` decides is compared: the screen text and the cursor. The
//! prompt-detection flags and `ansi_screen` belong to the `emulator` and
//! `render` modules, whose own replay covers them.

// clippy.toml relaxes this inside #[test] functions, not in their helpers.
#![allow(clippy::unwrap_used)]

use base64::{engine::general_purpose::STANDARD, Engine};
use provide_uterm::screen::{decode_cp437, Utf8Decoder};
use provide_uterm::vt::{Screen, Stream};
use serde_json::{json, Value};

const CORPUS: &str = concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../../conformance/fuzz/ansi_emulator_fuzz.json"
);

fn decode(value: &Value) -> Vec<u8> {
    STANDARD.decode(value.as_str().unwrap()).unwrap()
}

/// The screen text and cursor after `chunks`, decoded as the reference's
/// emulator decodes them: as CP437 unless the case says UTF-8.
fn drive(columns: i64, lines: i64, utf8: bool, chunks: &[Vec<u8>]) -> (String, Value) {
    let mut screen = Screen::new(columns, lines);
    let mut stream = Stream::new();
    // Off, the stream honours charset designations, as a UTF-8 session does.
    stream.use_utf8 = !utf8;
    let mut decoder = Utf8Decoder::default();
    for chunk in chunks {
        let text = if utf8 {
            decoder.decode(chunk)
        } else {
            decode_cp437(chunk)
        };
        stream.feed(&mut screen, &text);
    }
    let text = screen.display().join("\n");
    let cursor = screen.cursor();
    (text, json!({"x": cursor.x, "y": cursor.y}))
}

#[test]
fn emulator_streams() {
    let corpus: Value = serde_json::from_str(&std::fs::read_to_string(CORPUS).unwrap()).unwrap();
    assert_eq!(corpus["schema"], "provide-uterm/ansi-emulator-fuzz/1");
    let geometry = &corpus["geometry"];
    let (columns, lines) = (
        geometry["cols"].as_i64().unwrap(),
        geometry["rows"].as_i64().unwrap(),
    );
    assert_eq!((columns, lines), (20, 6));

    for (family, expected) in [("emulator", 128), ("hostile", 41), ("regressions", 3)] {
        let cases = corpus[family].as_array().unwrap();
        assert_eq!(cases.len(), expected, "{family}");
        assert_eq!(corpus["counts"][family], expected, "{family}");
        for case in cases {
            let utf8 = match case["receive_encoding"].as_str() {
                None | Some("cp437") => false,
                Some("utf-8") => true,
                Some(other) => panic!("unknown encoding {other}"),
            };
            let chunks: Vec<Vec<u8>> = case["chunks_b64"]
                .as_array()
                .unwrap()
                .iter()
                .map(decode)
                .collect();
            for (drive_name, chunks) in [("single", vec![chunks.concat()]), ("chunked", chunks)] {
                let want = &case[drive_name];
                let want_text = String::from_utf8(decode(&want["screen_b64"])).unwrap();
                let (text, cursor) = drive(columns, lines, utf8, &chunks);
                assert_eq!(text, want_text, "{} ({drive_name})", case["id"]);
                assert_eq!(cursor, want["cursor"], "{} ({drive_name})", case["id"]);
            }
        }
    }
}
