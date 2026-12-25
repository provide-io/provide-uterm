// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! A browser's intercept decision, parsed and sanitised.
#![no_main]

use libfuzzer_sys::fuzz_target;
use provide_uterm::tunnelclient::{parse_action_message, DENYLISTED_HEADERS};

fuzz_target!(|data: &[u8]| {
    let Ok(serde_json::Value::Object(msg)) = serde_json::from_slice(data) else {
        return;
    };
    let decision = parse_action_message(&msg);
    for name in decision.headers.unwrap_or_default().keys() {
        assert!(!DENYLISTED_HEADERS.contains(&name.to_lowercase().as_str()));
    }
});
