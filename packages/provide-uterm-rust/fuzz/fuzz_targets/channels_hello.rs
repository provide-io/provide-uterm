// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! A client's framed hello: parsing never panics, and grants never exceed
//! what the server supports.

#![no_main]

use libfuzzer_sys::fuzz_target;
use provide_uterm::channels::{parse_channel_hello, ChannelMap, Negotiated};

fuzz_target!(|body: &str| {
    // Supply the header, so inputs reach the payload rules.
    for raw in [
        body.to_owned(),
        format!("\u{10}\u{2}{:08x}:{body}", body.len()),
    ] {
        let Some(hello) = parse_channel_hello(&raw) else {
            continue;
        };
        let supported = ChannelMap::from([("a".to_owned(), 3), ("term".to_owned(), 2)]);
        let mut channels = Negotiated::new(supported.clone(), Some("a")).unwrap();
        channels.handle_hello(&hello, None).unwrap();
        for (name, version) in channels.granted() {
            assert!((1..=supported[name]).contains(version));
        }
    }
});
