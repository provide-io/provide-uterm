// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Any status and body a server answers with: a value or a typed error, and a
//! sanitized rendering of either, never a panic.

#![no_main]

use std::future::ready;
use std::sync::LazyLock;

use libfuzzer_sys::fuzz_target;
use provide_uterm::client::{
    BoxFuture, HijackClient, HttpRequest, HttpResponse, HttpTransport, TransportError,
};

/// Answers every request with the fuzzer's input.
struct Answer(u16, Vec<u8>);

impl HttpTransport for Answer {
    fn execute(&self, _: HttpRequest) -> BoxFuture<'_, Result<HttpResponse, TransportError>> {
        let (status, body) = (self.0, self.1.clone());
        Box::pin(ready(Ok(HttpResponse { status, body })))
    }
}

static RUNTIME: LazyLock<tokio::runtime::Runtime> = LazyLock::new(|| {
    tokio::runtime::Builder::new_current_thread()
        .enable_time()
        .build()
        .expect("runtime")
});

fuzz_target!(|input: (u16, &[u8])| {
    let (status, body) = input;
    let client = HijackClient::builder("http://server.test")
        .transport(Answer(status, body.to_vec()))
        .build()
        .expect("client");
    let success = (200..300).contains(&status);
    let list = RUNTIME.block_on(client.list_sessions());
    let object = RUNTIME.block_on(client.health());
    assert_eq!((list.is_ok(), object.is_ok()), (success, success));
    if let Err(error) = list {
        assert_eq!(error.status(), Some(status));
        let _ = format!("{error} {error:?} {}", error.body());
    }
});
