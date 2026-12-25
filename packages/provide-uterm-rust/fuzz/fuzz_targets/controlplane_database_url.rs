// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Control-plane database URLs. Resolves only; nothing is opened.

#![no_main]

use libfuzzer_sys::fuzz_target;
use provide_uterm::controlplane::sqlite::resolve_database_path;

fuzz_target!(|url: &str| {
    let _ = resolve_database_path(url);
    if let Ok(path) = resolve_database_path(&format!("sqlite://{url}")) {
        assert!(!path.is_empty());
    }
});
