// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! What an HTTP peer controls: method, URL, content type and body.
#![no_main]

use libfuzzer_sys::fuzz_target;
use provide_uterm::tunnelclient::{encode_body, format_log_line};

fuzz_target!(|data: &[u8]| {
    let text = String::from_utf8_lossy(data);
    let line = format_log_line(&text, &text, None, None, data.len());
    assert!(!line.chars().any(char::is_control));
    let fields = encode_body(data, &text);
    assert!(fields.len() <= 2);
});
