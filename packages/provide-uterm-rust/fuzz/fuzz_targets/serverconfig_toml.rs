// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! An exported settings document includes every effective value, even
//! when the loader originally had to infer the server's public address.

#![no_main]

use libfuzzer_sys::fuzz_target;
use provide_uterm::serverconfig::{config_from_toml, LoadOptions, UtermServerConfig};

fuzz_target!(|text: &str| {
    let Ok(config) = config_from_toml(text, &LoadOptions::default()) else {
        return;
    };
    let document = config.to_value();
    let again = UtermServerConfig::from_value(&document).expect("exported settings must load");
    assert!(again.server.names_public_address());
    assert!(again.to_value() == document);

    // The exported URL is explicit. Check all other fields, including the URL itself.
    let mut expected = config;
    expected.server.assumed_base_url = None;
    assert!(again == expected);
});
