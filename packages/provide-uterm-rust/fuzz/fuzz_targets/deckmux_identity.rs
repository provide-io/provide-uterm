// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! An identity frame from the gateway: `secret-length, secret, JSON`.
#![no_main]

use std::collections::HashSet;

use libfuzzer_sys::fuzz_target;
use provide_uterm::deckmux::{identity_as_principal, parse_identity_frame, presence_from_identity};

fuzz_target!(|data: &[u8]| {
    let Some((&length, rest)) = data.split_first() else {
        return;
    };
    let Some((secret, json)) = rest.split_at_checked(usize::from(length)) else {
        return;
    };
    let Ok(serde_json::Value::Object(frame)) = serde_json::from_slice(json) else {
        return;
    };
    let _ = parse_identity_frame(&frame, Some(secret));
    if let Some(identity) = parse_identity_frame(&frame, None) {
        let _ = presence_from_identity(&identity, "conn", &HashSet::<String>::new(), "viewer");
        let _ = identity_as_principal(identity);
    }
});
