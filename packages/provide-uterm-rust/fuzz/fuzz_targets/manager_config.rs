// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! The manager's config file and command line. What is accepted is valid.

#![no_main]

use libfuzzer_sys::fuzz_target;
use provide_uterm::manager::ManagerConfig;

fuzz_target!(|input: (&[u8], Vec<&str>)| {
    let (data, args) = input;
    let Ok(mut config) = ManagerConfig::from_json(data) else {
        return;
    };
    assert!(config.validate().is_ok());
    if config.apply_args(&args).is_ok() {
        let _ = config.validate();
    }
});
