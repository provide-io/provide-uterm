// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! A snapshot received from a worker: decoding never panics and what decodes
//! survives a re-encode.

#![no_main]

use libfuzzer_sys::fuzz_target;
use provide_uterm::session::Snapshot;

fuzz_target!(|data: &[u8]| {
    let Ok(snapshot) = serde_json::from_slice::<Snapshot>(data) else {
        return;
    };
    let encoded = serde_json::to_vec(&snapshot).expect("a decoded snapshot encodes");
    assert!(serde_json::from_slice::<Snapshot>(&encoded).is_ok());
});
