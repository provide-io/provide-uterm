// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Telnet IAC and ANSI escape consumption from a peer's bytes: no panic, no
//! error on any input short of the sequence cap.

#![no_main]

use libfuzzer_sys::fuzz_target;
use provide_uterm::filters::{consume_escape, consume_iac, MAX_SEQUENCE_BYTES};

fuzz_target!(|data: &[u8]| {
    for consume in [consume_iac::<&[u8]>, consume_escape::<&[u8]>] {
        let mut reader = data;
        let result = consume(&mut reader);
        assert!(result.is_ok() || data.len() > MAX_SEQUENCE_BYTES);
    }
});
