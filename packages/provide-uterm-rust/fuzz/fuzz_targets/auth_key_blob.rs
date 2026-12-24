// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! A public key offered by an unauthenticated client: no panic.

#![no_main]

use libfuzzer_sys::fuzz_target;
use provide_uterm::auth::fingerprint_from_openssh_blob;

fuzz_target!(|blob: &[u8]| {
    if let Ok(fingerprint) = fingerprint_from_openssh_blob(blob) {
        assert_eq!(fingerprint.len(), "SHA256:".len() + 43);
    }
});
