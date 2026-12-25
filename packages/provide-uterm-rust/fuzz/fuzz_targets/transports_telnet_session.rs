// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! A whole telnet session against a hostile peer: no panic, nothing but
//! telnet's own errors, and what the transport answers is itself well-formed
//! telnet with no payload in it.
//!
//! The first two bytes are the terminal size; the rest is what the peer sends.

#![no_main]

use std::time::Duration;

use libfuzzer_sys::fuzz_target;
use provide_uterm::transports::{
    parse_telnet_buffer, ConnectOptions, ConnectionTransport, TelnetTransport, TransportError,
};
use tokio::io::{duplex, AsyncReadExt, AsyncWriteExt};

const PIPE_BYTES: usize = 1 << 20;

async fn session(cols: u8, rows: u8, stream: &[u8]) {
    let options = ConnectOptions {
        cols: u16::from(cols).max(1),
        rows: u16::from(rows).max(1),
        ..ConnectOptions::default()
    };
    let (near, mut far) = duplex(PIPE_BYTES);
    let transport = TelnetTransport::new();
    transport.attach(near, None, &options).await.expect("valid");
    far.write_all(stream).await.expect("the pipe has room");
    let mut received = 0;
    // One read per iteration at least, so the count is bounded by the input.
    for _ in 0..=stream.len() {
        match transport.receive(1 << 16, Duration::ZERO).await {
            Ok(data) => received += data.len(),
            Err(TransportError::Closed(_)) => break,
            Err(error) => panic!("unexpected {error:?}"),
        }
        if received >= stream.len() {
            break;
        }
    }
    assert!(received <= stream.len());
    transport.disconnect().await.expect("infallible");

    let mut answers = Vec::new();
    far.read_to_end(&mut answers).await.expect("readable");
    let parsed = parse_telnet_buffer(&answers, false);
    assert_eq!(parsed.consumed, answers.len());
    assert!(parsed.payload.is_empty());
}

fuzz_target!(|data: &[u8]| {
    let [cols, rows, stream @ ..] = data else {
        return;
    };
    tokio::runtime::Builder::new_current_thread()
        .enable_time()
        .build()
        .expect("runtime")
        .block_on(session(*cols, *rows, stream));
});
