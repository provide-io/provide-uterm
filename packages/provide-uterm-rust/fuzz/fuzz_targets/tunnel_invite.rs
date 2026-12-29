// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! A presented invite against a stored record of arbitrary shape: no panic, a
//! redeemed invite never redeems twice.

#![no_main]

use libfuzzer_sys::fuzz_target;
use provide_uterm::tunnel::{hash_token, InviteRecord, MemStore, Store};
use serde_json::Value;

fuzz_target!(|input: (&str, &str, f64, &[u8])| {
    let (offered, session, now, stored) = input;
    let Ok(stored) = serde_json::from_slice::<Value>(stored) else {
        return;
    };
    let store = MemStore::new();
    store.put_invite(hash_token(offered.trim()), InviteRecord::from_json(&stored));
    if store.consume_invite(offered, session, now).is_some() {
        assert!(store.consume_invite(offered, session, now).is_none());
    }
});
