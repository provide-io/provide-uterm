// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! What a remote end writes to a session's telnet upstream: a client is given
//! exactly the payload, however it was split, and what the policy answers is
//! telnet with nothing else in it.
//!
//! The first five bytes are the size of the writes and the window size.

#![no_main]

use std::sync::Arc;

use libfuzzer_sys::fuzz_target;
use provide_uterm::embed::{
    ClientMetadata, DefaultTelnetPolicy, EmbedError, Hub, ScriptedTelnetUpstream, SessionOptions,
    UpstreamPipe, MAX_CARRY_BYTES,
};
use provide_uterm::transports::parse_telnet_buffer;

async fn session(size: usize, window_size: (u16, u16), stream: &[u8]) -> (Vec<u8>, Vec<u8>) {
    let policy = DefaultTelnetPolicy {
        window_size,
        ..DefaultTelnetPolicy::default()
    };
    let upstream = Arc::new(ScriptedTelnetUpstream::new(Arc::new(policy)));
    upstream.connect().await.expect("fresh");
    let session = Hub::new()
        .create_session(SessionOptions::default())
        .expect("valid");
    let client = ClientMetadata {
        queue_capacity: stream.len(),
        ..ClientMetadata::new("c")
    };
    let client = session.attach_client(client).await.expect("valid");
    session
        .connect_upstream(upstream.clone())
        .await
        .expect("infallible");
    let mut pushed = Ok(());
    for chunk in stream.chunks(size) {
        // The reader may not have had its turn yet.
        loop {
            pushed = upstream.push_wire(chunk);
            if !matches!(pushed, Err(EmbedError::LimitReached { .. })) {
                break;
            }
            tokio::task::yield_now().await;
        }
    }
    pushed.expect("still open");
    let want = parse_telnet_buffer(stream, false).payload.len();
    let mut payload = Vec::new();
    while payload.len() < want {
        payload.extend(client.receive().await.expect("attached"));
    }
    for _ in 0..=stream.len() {
        tokio::task::yield_now().await;
    }
    session.close().await.expect("not from an interceptor");
    assert!(client.receive().await.is_err());
    (payload, upstream.sent_wire().concat())
}

fuzz_target!(|data: &[u8]| {
    let [size, c1, c0, r1, r0, stream @ ..] = data else {
        return;
    };
    if stream.is_empty() || stream.len() > MAX_CARRY_BYTES {
        return;
    }
    let window = (
        u16::from_be_bytes([*c1, *c0]),
        u16::from_be_bytes([*r1, *r0]),
    );
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_time()
        .build()
        .expect("runtime");
    let whole = runtime.block_on(session(stream.len(), window, stream));
    let split = runtime.block_on(session(usize::from(*size).max(1), window, stream));
    assert_eq!(whole, split);
    assert_eq!(whole.0, parse_telnet_buffer(stream, false).payload);
    let answers = parse_telnet_buffer(&whole.1, false);
    assert!(answers.payload.is_empty());
    assert_eq!(answers.consumed, whole.1.len());
});
