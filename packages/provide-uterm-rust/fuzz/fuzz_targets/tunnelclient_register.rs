// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! The server's registration response and the endpoint it names.
#![no_main]

use libfuzzer_sys::fuzz_target;
use provide_uterm::tunnelclient::{resolve_ws_endpoint, Client, TunnelInfo};

fuzz_target!(|data: &[u8]| {
    if let Some(info) = TunnelInfo::parse(data) {
        let url = resolve_ws_endpoint("https://server.invalid", &info.ws_endpoint);
        let _ = Client::new(&url, &info.worker_token);
    }
});
