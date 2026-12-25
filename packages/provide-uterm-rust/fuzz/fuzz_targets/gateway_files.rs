// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! The files a gateway reads: resume tokens and host keys. No panic, and a
//! token that is read can be written and read again.

#![no_main]

use libfuzzer_sys::fuzz_target;
use provide_uterm::gateway::{parse_token_record, HostKey, HostKeyError};
use serde_json::json;

fuzz_target!(|data: &[u8]| {
    let Ok(text) = std::str::from_utf8(data) else {
        return;
    };
    if let Some(token) = parse_token_record(text) {
        let mut record = json!({"token": token.token()});
        if let Some(id) = token.player_id() {
            record["player_id"] = id.into();
        }
        assert_eq!(parse_token_record(&record.to_string()), Some(token));
    }
    match HostKey::parse(text) {
        Ok(_) | Err(HostKeyError::Parse(_)) => {}
        Err(error) => panic!("unexpected {error}"),
    }
});
