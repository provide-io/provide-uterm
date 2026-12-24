// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! The content parser behind `load_ans`.
#![no_main]

use libfuzzer_sys::fuzz_target;
use provide_uterm::fileio::parse_ans;

fuzz_target!(|data: &[u8]| {
    let _ = parse_ans(data);
});
