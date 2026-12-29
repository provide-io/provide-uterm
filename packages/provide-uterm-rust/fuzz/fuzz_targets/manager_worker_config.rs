// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Worker configs, which are YAML an operator points the manager at.

#![no_main]

use libfuzzer_sys::fuzz_target;
use provide_uterm::manager::parse_worker_config;

fuzz_target!(|text: &str| {
    if let Ok((worker_type, _)) = parse_worker_config(text) {
        assert!(!worker_type.is_empty());
    }
});
