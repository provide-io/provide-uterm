// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! The server's config file. What is accepted reads back as itself.

#![no_main]

use libfuzzer_sys::fuzz_target;
use provide_uterm::serverconfig::{config_from_toml, LoadOptions, UtermServerConfig};

fuzz_target!(|text: &str| {
    let Ok(config) = config_from_toml(text, &LoadOptions::default()) else {
        return;
    };
    let again = UtermServerConfig::from_value(&config.to_value());
    assert!(again.is_ok_and(|again| again == config));
});
