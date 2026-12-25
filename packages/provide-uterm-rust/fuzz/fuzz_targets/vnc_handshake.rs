// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Everything a server can say before the session starts, with and without a
//! password, on both clients. A valid opening of some length comes first, or
//! the fuzzer would spend its time spelling out the version banner.
#![no_main]

use std::io::Cursor;

use libfuzzer_sys::fuzz_target;
use provide_uterm::vnc::{LitevirtAiClient, RfbClient, RfbOptions, VncPassword};

fuzz_target!(|data: (bool, u8, u8, u8, &[u8])| {
    let (with_password, version, security, keep, noise) = data;
    let version = [b'3', b'7', b'8'][usize::from(version % 3)];
    let mut script = [&b"RFB 003.00"[..], &[version, b'\n']].concat();
    match version {
        b'3' => script.extend([0, 0, 0, security]),
        _ => script.extend([1, security]),
    }
    script.truncate(usize::from(keep));
    script.extend(noise);
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_time()
        .build()
        .unwrap();
    runtime.block_on(async {
        let options = RfbOptions {
            password: with_password.then(|| VncPassword::new(b"secret")),
            ..RfbOptions::default()
        };
        let stream = tokio::io::join(Cursor::new(script.clone()), tokio::io::sink());
        if let Ok(client) = RfbClient::from_stream(stream, &options).await {
            client.ended().await;
            assert!((1..=8192).contains(&client.width()));
            assert!((1..=8192).contains(&client.height()));
        }
        let reader = Cursor::new(script);
        let client = LitevirtAiClient::from_transport(reader, tokio::io::sink()).unwrap();
        client.run_handshake_and_loop().await;
    });
});
