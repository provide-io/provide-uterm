// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Any bytes on standard input, before and after the session is opened: the
//! session ends when they do, without a panic or a hang.

#![no_main]

use std::future::ready;
use std::io::Cursor;
use std::sync::LazyLock;
use std::time::Duration;

use libfuzzer_sys::fuzz_target;
use provide_uterm::client::{BoxFuture, HttpRequest, HttpResponse, HttpTransport, TransportError};
use provide_uterm::mcp::{Config, McpServer, Role};

const OPENING: &str = concat!(
    r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-06-18","#,
    r#""capabilities":{},"clientInfo":{"name":"fuzz","version":"0"}}}"#,
    "\n",
    r#"{"jsonrpc":"2.0","method":"notifications/initialized"}"#,
    "\n",
);

struct Empty;

impl HttpTransport for Empty {
    fn execute(&self, _: HttpRequest) -> BoxFuture<'_, Result<HttpResponse, TransportError>> {
        let body = b"{}".to_vec();
        Box::pin(ready(Ok(HttpResponse { status: 200, body })))
    }
}

static RUNTIME: LazyLock<tokio::runtime::Runtime> = LazyLock::new(|| {
    tokio::runtime::Builder::new_current_thread()
        .enable_time()
        .build()
        .expect("runtime")
});
static SERVER: LazyLock<McpServer> = LazyLock::new(|| {
    let config = Config {
        default_role: Role::Admin,
        ..Config::new("http://server.test")
    };
    McpServer::with_transport(&config, Empty).expect("server")
});

fuzz_target!(|input: (bool, &[u8])| {
    let (opened, bytes) = input;
    let mut stream = if opened {
        OPENING.as_bytes().to_vec()
    } else {
        Vec::new()
    };
    stream.extend_from_slice(bytes);
    let session = SERVER.clone().serve(Cursor::new(stream), tokio::io::sink());
    let ended =
        RUNTIME.block_on(async { tokio::time::timeout(Duration::from_secs(10), session).await });
    assert!(ended.is_ok(), "the session outlived its input");
});
