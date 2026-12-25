// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! A capture session's file. What is accepted reads back as itself.

#![no_main]

use libfuzzer_sys::fuzz_target;
use provide_uterm::capturestate::{CaptureRecord, RecordKind};
use serde_json::Value;

const ID: &str = "pam-a-capture-1-2";

const VALID: &str = r#"{"format":1,"kind":"live","session":{"session_id":"pam-a-capture-1-2","connector_type":"pty_capture","connector_config":{},"owner":null,"visibility":"private"},"recording_instance":"i","login":{"pid":1,"start_ticks":2},"screen":{"ansi":"x","cols":80,"rows":24},"scrollback":[],"saved_at":1.5}"#;

fuzz_target!(|content: &[u8]| {
    let _ = CaptureRecord::parse(content, ID, RecordKind::Previous);
    // Bytes alone rarely form a whole record, so they also replace parts of
    // one.
    let Ok(Value::Object(changes)) = serde_json::from_slice(content) else {
        return;
    };
    let mut data: Value = serde_json::from_str(VALID).unwrap();
    for (key, value) in changes {
        match key.strip_prefix('/') {
            Some(key) => data["session"][key] = value,
            None => data[key] = value,
        }
    }
    let data = data.to_string();
    if let Ok(record) = CaptureRecord::parse(data.as_bytes(), ID, RecordKind::Live) {
        let Ok(written) = record.encode() else {
            return;
        };
        let mut again = CaptureRecord::parse(&written, ID, RecordKind::Live).unwrap();
        again.ignored_keys.clone_from(&record.ignored_keys);
        assert_eq!(again, record);
    }
});
