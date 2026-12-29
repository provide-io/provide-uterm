// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Server messages after a good handshake, on both clients. The screen keeps
//! its size, and a direct session never shows a transparent drawn pixel.
#![no_main]

use std::io::Cursor;

use libfuzzer_sys::fuzz_target;
use provide_uterm::gui::GraphicalSession;
use provide_uterm::vnc::{LitevirtAiClient, RfbClient, RfbOptions};

/// 3.8, type None accepted, a 16x8 screen with no name.
const HANDSHAKE: &[u8] =
    b"RFB 003.008\n\x01\x01\0\0\0\0\0\x10\0\x08\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0";

fn check(session: &dyn GraphicalSession) {
    let shot = session.screenshot().unwrap();
    assert_eq!((shot.width(), shot.height()), (16, 8));
    for pixel in shot.pixels().chunks_exact(4) {
        assert!(pixel[3] == 255 || pixel == [0; 4]);
    }
}

fuzz_target!(|messages: &[u8]| {
    let script = [HANDSHAKE, messages].concat();
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_time()
        .build()
        .unwrap();
    runtime.block_on(async {
        let stream = tokio::io::join(Cursor::new(script.clone()), tokio::io::sink());
        let client = RfbClient::from_stream(stream, &RfbOptions::default())
            .await
            .unwrap();
        client.ended().await;
        check(&client);

        let client =
            LitevirtAiClient::from_transport(Cursor::new(script), tokio::io::sink()).unwrap();
        client.run_handshake_and_loop().await;
        check(&client);
    });
});
