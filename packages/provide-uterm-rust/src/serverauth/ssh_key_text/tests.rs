// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Replays `sshkeys_golden.json`.

use proptest::prelude::*;
use serde_json::{json, Value};

use super::*;

const CORPUS: &str = include_str!("../../../../provide-uterm-ts/testdata/sshkeys_golden.json");

fn corpus() -> Value {
    serde_json::from_str(CORPUS).unwrap()
}

fn rows<'a>(corpus: &'a Value, section: &str, count: usize) -> &'a [Value] {
    let rows = corpus[section].as_array().unwrap();
    assert_eq!(rows.len(), count, "{section}");
    rows
}

fn line(row: &Value) -> String {
    if let Some(line) = row["line"].as_str() {
        return line.to_owned();
    }
    let text = |name: &str| row[name].as_str().unwrap();
    let times = usize::try_from(row["times"].as_u64().unwrap()).unwrap();
    text("head").to_owned() + &text("repeat").repeat(times) + text("tail")
}

#[test]
fn every_line_is_read_as_by_the_reference() {
    for row in rows(&corpus(), "lines", 95) {
        let mut found = match parse_public_key(&line(row)) {
            Ok(key) => json!({
                "key_type": key.key_type,
                "text": key.text,
                "fingerprint": key.fingerprint,
            }),
            Err(error) => json!({"refused": error.as_str(), "message": error.to_string()}),
        };
        for name in ["name", "line", "head", "repeat", "times", "tail"] {
            if let Some(value) = row.get(name) {
                found[name] = value.clone();
            }
        }
        assert_eq!(&found, row, "{}", row["name"]);
    }
}

#[test]
fn every_name_is_taken_or_not_as_by_the_reference() {
    let corpus = corpus();
    for row in rows(&corpus, "names", 35) {
        let text = row["text"].as_str().unwrap();
        let found = json!({
            "text": text,
            "name": clean_name(text),
            "shown": without_controls(text),
        });
        assert_eq!(&found, row);
    }
    let limits = json!({
        "max_line_bytes": MAX_KEY_LINE_BYTES,
        "min_rsa_bits": MIN_RSA_BITS,
        "max_rsa_bits": MAX_RSA_BITS,
        "max_name_chars": MAX_KEY_NAME_CHARS,
    });
    assert_eq!(corpus["limits"], limits);
}

proptest! {
    #[test]
    fn no_line_breaks_it(line in "\\PC*", kind in 0..POINTS.len(), blob in prop::collection::vec(any::<u8>(), 0..64)) {
        let _ = parse_public_key(&line);
        let line = format!("{} {}", POINTS[kind].0, BASE64_STANDARD.encode(blob));
        let _ = parse_public_key(&line);
    }
}
