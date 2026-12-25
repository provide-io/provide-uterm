// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Definitions from a REST payload: whatever validates is within bounds, and
//! its public copy carries no secret.

#![no_main]

use libfuzzer_sys::fuzz_target;
use provide_uterm::graphical::{Definition, Protocol};
use provide_uterm::pycompat::loads;

type Input<'a> = (
    &'a str,
    &'a str,
    &'a str,
    Option<&'a str>,
    Option<&'a str>,
    &'a str,
    i64,
);

fuzz_target!(|input: Input<'_>| {
    let (target_id, tenant_id, protocol, endpoint, reference, config, width) = input;
    let mut target = Definition {
        target_id: target_id.to_owned(),
        tenant_id: tenant_id.to_owned(),
        protocol: protocol.to_owned(),
        endpoint: endpoint.map(str::to_owned),
        secret: reference.map(str::to_owned),
        ca_secret_ref: reference.map(str::to_owned),
        width,
        ..Definition::default()
    };
    if let Ok(serde_json::Value::Object(config)) = loads(config) {
        target.config = config;
    }
    let valid = target.validate().is_ok();
    if valid {
        assert!((1..=8192).contains(&target.width));
        assert!(target.target_id.trim_end().len() <= 128);
        assert!(Protocol::parse(&target.protocol).is_some());
    }
    let wire = target.public_copy().to_wire();
    assert!(!wire.contains_key("secret") && !wire.contains_key("ca_secret_ref"));
});
