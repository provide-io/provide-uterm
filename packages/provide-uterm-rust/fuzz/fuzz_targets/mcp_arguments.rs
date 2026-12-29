// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Any arguments for any tool, and any answer from the server: the tool
//! replies, asks nothing but its own server, and never shows the token.

#![no_main]

use std::future::ready;
use std::sync::LazyLock;

use libfuzzer_sys::fuzz_target;
use provide_uterm::client::{BoxFuture, HttpRequest, HttpResponse, HttpTransport, TransportError};
use provide_uterm::mcp::{Config, McpServer, Role};
use serde_json::{Map, Value};

const TOKEN: &str = "fuzz-secret-token"; // pragma: allowlist secret

/// Answers every request with the fuzzer's input.
struct Answer(u16, Vec<u8>);

impl HttpTransport for Answer {
    fn execute(&self, request: HttpRequest) -> BoxFuture<'_, Result<HttpResponse, TransportError>> {
        assert_eq!(request.url.host_str(), Some("server.test"));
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
static TOOLS: LazyLock<Vec<String>> = LazyLock::new(|| {
    let tools = McpServer::tools();
    tools.into_iter().map(|tool| tool.name.into()).collect()
});

/// Fills the tool's parameters by position from a JSON array, so that inputs
/// need not spell their names, or takes a JSON object as it is.
fn arguments(tool: &str, json: &str) -> Option<Map<String, Value>> {
    match serde_json::from_str(json).ok()? {
        Value::Object(object) => Some(object),
        Value::Array(values) => {
            let tool = McpServer::tools().into_iter().find(|t| t.name == tool)?;
            let names = tool.input_schema.get("properties")?.as_object()?;
            Some(names.keys().cloned().zip(values).collect())
        }
        _ => None,
    }
}

fuzz_target!(|input: (u8, u16, &[u8], &str)| {
    let (tool, status, body, json) = input;
    let tool = &TOOLS[usize::from(tool) % TOOLS.len()];
    let Some(arguments) = arguments(tool, json) else {
        return;
    };
    let config = Config {
        default_role: Role::Admin,
        ..Config::new("http://server.test")
    }
    .bearer_token(TOKEN);
    let server = McpServer::with_transport(&config, Answer(status, body.to_vec())).expect("server");
    let result = RUNTIME.block_on(server.call(None, tool, arguments));
    assert_eq!(
        result.structured_content.is_none(),
        result.is_error == Some(true)
    );
    let sent = serde_json::to_string(&result).expect("result");
    assert!(!sent.contains(TOKEN), "{sent}");
});
