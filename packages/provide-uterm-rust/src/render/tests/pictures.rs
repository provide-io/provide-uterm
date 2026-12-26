// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! What the reference draws of a picture file, by its corpora `pictures`,
//! `bitmaps` and `tiffs`.

use base64::Engine as _;
use serde_json::{json, Value};

use crate::render::{image_to_ansi_frames, AnsiFrames, ColorMode};

const PICTURES: &str = include_str!("../../../../provide-uterm-ts/testdata/pictures_golden.json");
const BITMAPS: &str = include_str!("../../../../provide-uterm-ts/testdata/bitmaps_golden.json");
const TIFFS: &str = include_str!("../../../../provide-uterm-ts/testdata/tiffs_golden.json");

/// Rows whose frames are not the reference's, with how far they are off.
fn differing(corpus: &str, count: usize) -> Vec<String> {
    let corpus: Value = serde_json::from_str(corpus).unwrap();
    let rows = corpus["rows"].as_array().unwrap();
    assert_eq!(rows.len(), count);
    let mut differ = Vec::new();
    for row in rows {
        let data = row["data"].as_str().unwrap();
        let data = base64::engine::general_purpose::STANDARD.decode(data);
        // A corpus of files of one size says that size once, in pixels.
        let size = |name: &str, all: &str, pixels: i64| {
            let own = row[name].as_i64();
            own.unwrap_or_else(|| corpus[all].as_i64().unwrap() / pixels)
        };
        let (cols, lines) = (size("cols", "width", 1), size("rows", "height", 2));
        let read = image_to_ansi_frames(&data.unwrap(), cols, lines, ColorMode::Truecolor);
        let want = row.get("frames").unwrap_or_else(|| &row["drawn"]);
        let (frames, fps) = match &read {
            Ok(AnsiFrames { frames, fps }) => (json!(frames), json!(fps)),
            Err(_) => (Value::Null, Value::Null),
        };
        let is_as_fast = row.get("fps").is_none_or(|want| fps == *want);
        if frames != *want || !is_as_fast {
            let why = read.err().map(|error| error.to_string());
            differ.push(format!(
                "{}: {}",
                row["name"],
                why.unwrap_or_else(|| off(&frames, want))
            ));
        }
    }
    differ
}

/// By how much the numbers of two rows of frames differ at most.
fn off(got: &Value, want: &Value) -> String {
    let Some(want) = want.as_array() else {
        return "drawn, not refused".to_owned();
    };
    let got = got.as_array().unwrap();
    if got.len() != want.len() {
        return format!("{} frames, not {}", got.len(), want.len());
    }
    let mut most = 0;
    for (got, want) in got.iter().zip(want) {
        let (got, want) = (
            super::image::cells(got.as_str().unwrap()),
            super::image::cells(want.as_str().unwrap()),
        );
        let pairs = got.iter().flatten().zip(want.iter().flatten());
        most = pairs.map(|(a, b)| a.abs_diff(*b)).fold(most, u8::max);
    }
    format!("off by {most}")
}

#[test]
fn pictures() {
    let differ = differing(PICTURES, 95);
    assert!(differ.is_empty(), "{} {differ:#?}", differ.len());
}

#[test]
fn bitmaps() {
    let differ = differing(BITMAPS, 153);
    assert!(differ.is_empty(), "{} {differ:#?}", differ.len());
}

#[test]
fn tiffs() {
    // Their colors take a profile, or tables of the library that Pillow asks for them.
    let not_read = ["YCbCr", "Lab"].map(|name| format!("\"{name}\": image is damaged"));
    assert_eq!(differing(TIFFS, 310), not_read);
}

/// Every file ends in frames or an error when it is cut or changed.
#[test]
fn broken_files_do_no_harm() {
    let mut rows = 0;
    for corpus in [PICTURES, BITMAPS, TIFFS] {
        let corpus: Value = serde_json::from_str(corpus).unwrap();
        for row in corpus["rows"].as_array().unwrap().iter().step_by(9) {
            rows += 1;
            let data =
                base64::engine::general_purpose::STANDARD.decode(row["data"].as_str().unwrap());
            let data = data.unwrap();
            for at in (0..data.len()).step_by(data.len().div_ceil(300)) {
                let mut changed = data.clone();
                changed[at] ^= 0xff;
                for broken in [&data[..at], &changed] {
                    let _ = image_to_ansi_frames(broken, 2, 1, ColorMode::Ansi16);
                }
            }
        }
    }
    assert_eq!(rows, 11 + 17 + 35);
}
