// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! RFB and litevirt endpoints.

#![no_main]

use libfuzzer_sys::fuzz_target;
use provide_uterm::graphical::{parse_litevirt_endpoint, parse_rfb_endpoint};

fuzz_target!(|text: &str| {
    for (host, port) in [
        parse_rfb_endpoint(Some(text)),
        parse_litevirt_endpoint(Some(text)),
    ]
    .into_iter()
    .flatten()
    {
        assert!(!host.is_empty() && port > 0);
        assert!(!host.contains(['/', '?', '#', '\t', '\r', '\n']));
    }
});
