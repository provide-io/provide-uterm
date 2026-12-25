// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! A connector configuration, the URL of a WebSocket upstream included, is a
//! connector or an error, and neither says the password. The first byte picks
//! the type; the rest is JSON, or else the URL itself.
#![no_main]

use libfuzzer_sys::fuzz_target;
use provide_uterm::connectors::build;
use serde_json::{Map, Value};

fuzz_target!(|data: &[u8]| {
    let Some((&kind, data)) = data.split_first() else {
        return;
    };
    let kinds = ["telnet", "ssh", "websocket", "shell", "pty_capture"];
    let kind = kinds[usize::from(kind) % kinds.len()];
    let mut config = match serde_json::from_slice(data) {
        Ok(Value::Object(config)) => config,
        _ => {
            let mut config = Map::new();
            config.insert("url".into(), String::from_utf8_lossy(data).into());
            config
        }
    };
    if kind == "ssh" {
        config.insert("password".into(), "hunter2".into());
    }
    match build("s", "n", kind, &config) {
        Ok(connector) => {
            let said = connector.analysis();
            assert!(kind != "ssh" || !said.contains("password"));
            assert!(kind != "websocket" || !said.contains('@'));
        }
        Err(error) => assert!(kind != "ssh" || !error.to_string().contains("hunter2")),
    }
});
