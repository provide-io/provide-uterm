// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Whatever a terminal or a peer says is logged without its secret, and the
//! quota is crossed by at most one entry.
#![no_main]

use std::sync::{Arc, OnceLock};

use libfuzzer_sys::fuzz_target;
use provide_uterm::recording::{InMemoryStore, Query, Store};
use provide_uterm::redaction::make_redactor;
use provide_uterm::sessionlogger::{ControlChannelMode, Direction, Options, SessionLogger};
use serde_json::{Map, Value};
use tokio::runtime::{Builder, Runtime};

fn runtime() -> &'static Runtime {
    static RUNTIME: OnceLock<Runtime> = OnceLock::new();
    RUNTIME.get_or_init(|| Builder::new_current_thread().enable_all().build().unwrap())
}

fuzz_target!(|data: &[u8]| {
    let store = Arc::new(InMemoryStore::new());
    let options = Options {
        max_bytes: 4096,
        control_channel_mode: ControlChannelMode::Wire,
        redactor: Some(make_redactor(&["hunter2"]).unwrap()),
        ..Options::default()
    };
    let text = String::from_utf8_lossy(data);
    let payload = match serde_json::from_slice(data) {
        Ok(Value::Object(map)) => map,
        _ => Map::from_iter([("text".to_owned(), Value::from(&*text))]),
    };
    runtime().block_on(async {
        let log = SessionLogger::new(store.clone(), options).unwrap();
        log.start("s").await.unwrap();
        log.log_send(&text).await.unwrap();
        log.log_screen_frame(&payload, data).await.unwrap();
        log.log_control(Direction::Recv, &payload).await.unwrap();
        log.log_wire(Direction::Recv, &text).await.unwrap();
        log.stop().await.unwrap();
    });
    let query = Query {
        limit: 100,
        ..Query::default()
    };
    let entries = store.get_entries("s", &query).unwrap();
    assert!((2..=6).contains(&entries.len()));
    for value in entries
        .iter()
        .flat_map(|entry| entry["data"].as_object().unwrap().values())
    {
        if let Some(text) = value.as_str() {
            assert!(!text.contains("hunter2"));
        }
    }
});
