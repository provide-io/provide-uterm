// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Control-message builders over arbitrary JSON: accepted link patterns are
//! a fixed point.

#![no_main]

use libfuzzer_sys::fuzz_target;
use provide_uterm::ctrlmsg::{make_link_patterns, Payload};
use provide_uterm::pycompat::loads;

fuzz_target!(|text: &str| {
    let Ok(value) = loads(text) else { return };
    if let Some(entries) = value.as_array() {
        let entries: Vec<Payload> = entries
            .iter()
            .filter_map(|e| e.as_object().cloned())
            .collect();
        if let Ok(msg) = make_link_patterns(&entries) {
            let accepted: Vec<Payload> = msg["patterns"]
                .as_array()
                .unwrap()
                .iter()
                .map(|e| e.as_object().unwrap().clone())
                .collect();
            assert_eq!(make_link_patterns(&accepted).unwrap(), msg);
        }
    }
});
