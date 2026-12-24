// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! One `authorized_keys` line: no panic.

#![no_main]

use libfuzzer_sys::fuzz_target;
use provide_uterm::auth::parse_authorized_keys_line;

fuzz_target!(|line: &str| {
    if let Ok(entry) = parse_authorized_keys_line(line) {
        assert!(entry.fingerprint.starts_with("SHA256:"));
    }
});
