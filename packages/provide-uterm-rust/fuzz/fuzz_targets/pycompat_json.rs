// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! JSON decoding and CPython-style encoding: no panic on any text, and
//! encoding what was decoded is a fixed point in every style.

#![no_main]

use libfuzzer_sys::fuzz_target;
use provide_uterm::pycompat::{dumps, loads, str_repr, DumpsOptions};

fuzz_target!(|text: &str| {
    let _ = str_repr(text);
    let Ok(value) = loads(text) else { return };
    for options in [
        DumpsOptions::PYTHON_DEFAULT,
        DumpsOptions::CANONICAL,
        DumpsOptions::WIRE,
    ] {
        let encoded = dumps(&value, &options);
        // A literal beyond f64 range encodes as Infinity, as CPython's does,
        // and that is not JSON.
        if let Ok(decoded) = loads(&encoded) {
            assert_eq!(dumps(&decoded, &options), encoded);
        } else {
            assert!(encoded.contains("Infinity"));
        }
    }
});
