// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Properties of log replay over arbitrary and well-formed logs.

// Helpers outside `#[test]` functions assert by panicking, as tests do.
#![allow(clippy::unwrap_used)]

use std::fmt::Write as _;
use std::path::PathBuf;

use base64::engine::general_purpose::STANDARD;
use base64::Engine as _;
use proptest::prelude::*;
use provide_uterm::replay::{rebuild_raw_stream, replay_log, ReplayOptions};
use serde_json::json;

fn options() -> ReplayOptions {
    ReplayOptions {
        sleep: Box::new(|_| {}),
        on_corrupt_line: Box::new(|_, _| {}),
        ..ReplayOptions::default()
    }
}

fn log(dir: &tempfile::TempDir, content: &[u8]) -> PathBuf {
    let path = dir.path().join("log.jsonl");
    std::fs::write(&path, content).unwrap();
    path
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(64))]

    #[test]
    fn arbitrary_logs_do_not_panic(content: Vec<u8>) {
        let dir = tempfile::tempdir().unwrap();
        let path = log(&dir, &content);
        let _ = replay_log(&path, &mut Vec::new(), options());
        let _ = rebuild_raw_stream(&path, dir.path().join("out"));
    }

    #[test]
    fn raw_bytes_round_trip(
        chunks in prop::collection::vec(prop::collection::vec(any::<u8>(), 0..64), 0..8),
    ) {
        let dir = tempfile::tempdir().unwrap();
        let mut lines = String::new();
        for chunk in &chunks {
            let record = json!({"event": "read", "data": {"raw_bytes_b64": STANDARD.encode(chunk)}});
            writeln!(lines, "{record}").unwrap();
        }
        let out = dir.path().join("out");
        rebuild_raw_stream(log(&dir, lines.as_bytes()), &out).unwrap();
        prop_assert_eq!(std::fs::read(out).unwrap(), chunks.concat());
    }
}
