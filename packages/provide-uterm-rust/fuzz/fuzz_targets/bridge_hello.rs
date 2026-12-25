// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! The protocol range of an untrusted hello: no panic, and a selected version
//! is one both sides speak.

#![no_main]

use libfuzzer_sys::fuzz_target;
use provide_uterm::bridge::{
    negotiate_from_hello, parse_client_range, MAX_PROTOCOL_VERSION, MIN_PROTOCOL_VERSION,
};
use provide_uterm::pycompat::loads;
use serde_json::{json, Value};

fuzz_target!(|text: &str| {
    // Whatever parses is tried as the hello itself and as each part of it.
    let Ok(value) = loads(text) else {
        return;
    };
    let hellos = [
        value.clone(),
        json!({ "protocol": value }),
        json!({ "protocol": { "min": value, "max": value } }),
        json!({ "protocol_version": value }),
    ];
    for hello in hellos {
        let Value::Object(hello) = hello else {
            continue;
        };
        let (min, max) = parse_client_range(&hello);
        assert!(min >= 1 && max >= 1);
        if let Ok(version) = negotiate_from_hello(&hello) {
            assert!((min..=max).contains(&version));
            assert!((MIN_PROTOCOL_VERSION..=MAX_PROTOCOL_VERSION).contains(&version));
        }
    }
});
