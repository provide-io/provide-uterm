// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! `known_hosts` parsing and matching: no panic on any file, and a key is
//! accepted only if the file holds it.
//!
//! The input is the host name, a newline, then the file.

#![no_main]

use libfuzzer_sys::fuzz_target;
use provide_uterm::transports::KnownHosts;
use russh::keys::PublicKey;

const KEY: &str =
    "ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIAABAgMEBQYHCAkKCwwNDg8QERITFBUWFxgZGhscHR4f";

fuzz_target!(|data: &[u8]| {
    let text = String::from_utf8_lossy(data);
    let (host, file) = text.split_once('\n').unwrap_or(("host", &text));
    let key = PublicKey::from_openssh(KEY).expect("a well-formed key");
    let body = KEY.split_whitespace().nth(1).expect("a body");

    if let Ok(known) = KnownHosts::parse(file) {
        for port in [22, 2222] {
            if known.check(host, port, &key).is_ok() {
                assert!(file.contains(body));
            }
        }
    }
    // Patterns, reached without having to invent a key.
    let line = format!("{} {KEY}\n", file.replace(char::is_whitespace, ""));
    if let Ok(known) = KnownHosts::parse(&line) {
        let _ = known.check(host, 22, &key);
        let revoked = format!("{line}@revoked * {KEY}\n");
        let known = KnownHosts::parse(&revoked).expect("one more valid line");
        known.check(host, 22, &key).expect_err("revoked");
    }
});
