// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! What tunnel agents send: any message is read, and none becomes a frame of
//! the server's own.

#![no_main]

use libfuzzer_sys::fuzz_target;
use provide_uterm::server::TunnelMessage;

fuzz_target!(|message: &[u8]| {
    if let TunnelMessage::Http(frame) = TunnelMessage::parse(message, 1.0) {
        let kind = frame.get("type").and_then(|kind| kind.as_str());
        assert!(kind.is_none_or(|kind| kind.starts_with("http")));
    }
});
