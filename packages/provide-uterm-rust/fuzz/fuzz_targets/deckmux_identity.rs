// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! An identity frame from the gateway: `secret-length, secret, JSON`. The JSON
//! is read as a whole frame and as the value of each field of a signed one.
#![no_main]

use std::collections::HashSet;

use libfuzzer_sys::fuzz_target;
use provide_uterm::ctrlmsg::{make_identity, IdentityOptions, Payload};
use provide_uterm::deckmux::{identity_as_principal, parse_identity_frame, presence_from_identity};
use provide_uterm::pycompat::loads;
use serde_json::Value;

/// Parses with and without the secret. A frame that verifies is one that
/// parses, to the same identity.
fn parse(frame: &Payload, secret: &[u8]) -> bool {
    let unsigned = parse_identity_frame(frame, None);
    let signed = parse_identity_frame(frame, Some(secret));
    assert!(signed.is_none() || signed == unsigned);
    if let Some(identity) = unsigned {
        let _ = presence_from_identity(&identity, "conn", &HashSet::<String>::new(), "viewer");
        let _ = identity_as_principal(identity);
    }
    signed.is_some()
}

fuzz_target!(|data: &[u8]| {
    let Some((&length, rest)) = data.split_first() else {
        return;
    };
    let Some((secret, json)) = rest.split_at_checked(usize::from(length)) else {
        return;
    };
    let Ok(value) = loads(&String::from_utf8_lossy(json)) else {
        return;
    };
    if let Value::Object(frame) = &value {
        parse(frame, secret);
    }

    let options = IdentityOptions {
        fingerprint: "fp".to_owned(),
        secret: secret.to_vec(),
        ..IdentityOptions::default()
    };
    let signed = make_identity("sre:alice", options).unwrap();
    assert!(parse(&signed, secret));
    for field in [
        "type",
        "version",
        "subject",
        "fingerprint",
        "transport",
        "claims",
        "signature",
    ] {
        let mut frame = signed.clone();
        frame.insert(field.to_owned(), value.clone());
        // Claims that are not an object count as none, which is what was
        // signed; any other field the frame verifies with is unchanged.
        let verified = parse(&frame, secret);
        if !secret.is_empty() && field != "claims" && frame[field] != signed[field] {
            assert!(!verified, "{field}");
        }
    }
});
