// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Control-message builders over arbitrary JSON: accepted link patterns are
//! a fixed point, and signing survives a wire round trip.

#![no_main]

use libfuzzer_sys::fuzz_target;
use provide_uterm::controlchannel::{encode_control_frame, Chunk, Decoder};
use provide_uterm::ctrlmsg::{make_identity, make_link_patterns, IdentityOptions, Payload};
use provide_uterm::pycompat::loads;

fn sign(claims: Payload) -> Payload {
    let options = IdentityOptions {
        claims: Some(claims),
        secret: b"fuzz".to_vec(),
        ..IdentityOptions::default()
    };
    make_identity("user:fuzz", options).unwrap()
}

fuzz_target!(|text: &str| {
    let Ok(value) = loads(text) else { return };
    if let Some(entries) = value.as_array() {
        let entries: Vec<Payload> = entries
            .iter()
            .filter_map(|e| e.as_object().cloned())
            .collect();
        if let Ok(msg) = make_link_patterns(&entries) {
            let accepted: Vec<Payload> = msg["patterns"]
                .as_array()
                .unwrap()
                .iter()
                .map(|e| e.as_object().unwrap().clone())
                .collect();
            assert_eq!(make_link_patterns(&accepted).unwrap(), msg);
        }
    } else if let Some(claims) = value.as_object() {
        let msg = sign(claims.clone());
        // Deeply nested claims are legitimately refused by the decoder.
        if let Ok(events) = Decoder::default().feed(&encode_control_frame(&msg)) {
            let [Chunk::Control(received)] = events.as_slice() else {
                panic!("one frame in, {} events out", events.len())
            };
            let claims = received["claims"].as_object().unwrap().clone();
            assert_eq!(sign(claims)["signature"], msg["signature"]);
        }
    }
});
