// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
#![no_main]

use libfuzzer_sys::fuzz_target;
use provide_uterm::serverauth::{JwtOptions, JwtVerifier};

// A token nobody signed is refused, whatever it holds, and so is any text
// offered as a key.
fuzz_target!(|text: &str| {
    let options = JwtOptions {
        algorithms: ["HS256", "HS512", "RS256", "ES256", "EdDSA"]
            .map(str::to_owned)
            .to_vec(),
        issuer: Some("issuer".to_owned()),
        audience: Some("audience".to_owned()),
        leeway: 15.0,
        require: vec!["sub".to_owned(), "exp".to_owned()],
    };
    let key = JwtVerifier::from_key_text("a-key-for-fuzzing-of-32-bytes-or-more").unwrap();
    assert!(key.decode(text, &options, 1.7e9).is_err());
    if let Ok(key) = JwtVerifier::from_key_text(text) {
        assert!(key.decode(text, &options, 1.7e9).is_err());
    }
});
