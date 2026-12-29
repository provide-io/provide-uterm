// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
#![no_main]

use axum::http::{HeaderMap, HeaderName, HeaderValue};
use libfuzzer_sys::fuzz_target;
use provide_uterm::serverauth::{
    extract_bearer_token, parse_peer_ip, verify_webhook_signature, AuthRequest,
};

// Header bytes as they come off the wire: credentials, cookies, addresses and
// webhook signatures.
fuzz_target!(|lines: Vec<(u8, Vec<u8>)>| {
    const NAMES: [&str; 5] = [
        "authorization",
        "cookie",
        "x-uterm-role",
        "x-uterm-signature",
        "x-uterm-timestamp",
    ];
    let mut headers = HeaderMap::new();
    for (name, value) in &lines {
        let name = NAMES[usize::from(*name) % NAMES.len()];
        if let Ok(value) = HeaderValue::from_bytes(value) {
            headers.append(HeaderName::from_static(name), value);
        }
    }
    let request = AuthRequest::from_headers(&headers, None);
    let token = extract_bearer_token(&request);
    assert!(token.is_none_or(|token| !token.is_empty()));
    assert!(request
        .cookie("uterm_token")
        .is_none_or(|value| !value.is_empty()));
    let role = request.header("x-uterm-role").unwrap_or_default();
    if let Some(ip) = parse_peer_ip(role) {
        assert_eq!(ip, ip.to_canonical());
    }
    assert!(!verify_webhook_signature(
        "secret",
        b"body",
        request.header("x-uterm-signature"),
        request.header("x-uterm-timestamp"),
        1.7e9,
    ));
});
