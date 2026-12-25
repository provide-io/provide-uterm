// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Properties of the session logger over whatever a terminal or a peer says.

#![cfg(test)]
// Reason: a test asserts by panicking, in its helpers as in its test functions.
#![allow(clippy::unwrap_used, clippy::panic)]

use std::future::Future;
use std::sync::Arc;

use base64::engine::general_purpose::STANDARD;
use base64::Engine as _;
use proptest::prelude::*;
use provide_uterm::recording::{Event, InMemoryStore, LocalFileStore, Query, Store};
use provide_uterm::redaction::make_redactor;
use provide_uterm::sessionlogger::{ControlChannelMode, Direction, Options, SessionLogger};
use serde_json::{json, Value};

fn run<T>(future: impl Future<Output = T>) -> T {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap()
        .block_on(future)
}

fn entries(store: &dyn Store) -> Vec<Event> {
    let query = Query {
        limit: 500,
        ..Query::default()
    };
    store.get_entries("s", &query).unwrap()
}

fn wire(max_bytes: u64, batch_size: usize) -> Options {
    Options {
        max_bytes,
        batch_size,
        control_channel_mode: ControlChannelMode::Wire,
        redactor: Some(make_redactor(&["hunter2"]).unwrap()),
        ..Options::default()
    }
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(64))]

    /// No way in records the secret, as text or as bytes.
    #[test]
    fn a_secret_never_reaches_the_store(
        before in "\\PC{0,20}",
        after in "\\PC{0,20}",
        key in "[a-z_]{1,12}",
    ) {
        let text = format!("{before}hunter2{after}");
        let store = Arc::new(InMemoryStore::new());
        run(async {
            let log = SessionLogger::new(store.clone(), wire(0, 100)).unwrap();
            log.start("s").await.unwrap();
            let mut data = serde_json::Map::new();
            data.insert(key, json!([{"deep": text}]));
            log.log_send(&text).await.unwrap();
            log.log_screen_frame(&data, text.as_bytes()).await.unwrap();
            log.log_event("e", &data).await.unwrap();
            log.log_wire(Direction::Recv, &text).await.unwrap();
            log.log_control(Direction::Recv, &data).await.unwrap();
            log.stop().await.unwrap();
        });
        let entries = entries(&*store);
        prop_assert_eq!(entries.len(), 7);
        for entry in entries {
            prop_assert!(!serde_json::to_string(&entry).unwrap().contains("hunter2"));
            for key in ["bytes_b64", "raw_bytes_b64"] {
                if let Some(bytes) = entry["data"].get(key).and_then(Value::as_str) {
                    let bytes = STANDARD.decode(bytes).unwrap();
                    prop_assert!(!String::from_utf8_lossy(&bytes).contains("hunter2"));
                }
            }
        }
    }

    /// The file holds what was logged, in order, however it was batched.
    #[test]
    fn a_recording_reads_back_as_logged(
        keys in proptest::collection::vec(any::<String>(), 0..12),
        batch_size in 1_usize..5,
    ) {
        let dir = tempfile::tempdir().unwrap();
        let store = Arc::new(LocalFileStore::new(dir.path()));
        run(async {
            let options = Options { batch_size, ..Options::default() };
            let log = SessionLogger::new(store.clone(), options).unwrap();
            log.start("s").await.unwrap();
            for key in &keys {
                log.log_send(key).await.unwrap();
            }
            log.stop().await.unwrap();
        });
        let got: Vec<_> = entries(&*store)
            .iter()
            .filter(|entry| entry["event"] == "send")
            .map(|entry| entry["data"]["keys"].as_str().unwrap().to_owned())
            .collect();
        prop_assert_eq!(got, keys);
    }

    /// A quota is crossed by at most one entry.
    #[test]
    fn the_quota_holds(max_bytes in 1_u64..4000, sizes in proptest::collection::vec(0_usize..300, 1..30)) {
        let store = Arc::new(InMemoryStore::new());
        run(async {
            let log = SessionLogger::new(store.clone(), wire(max_bytes, 3)).unwrap();
            log.start("s").await.unwrap();
            for size in &sizes {
                log.log_send(&"x".repeat(*size)).await.unwrap();
            }
            log.flush().await.unwrap();
        });
        let sizes: Vec<u64> = entries(&*store)
            .into_iter()
            .map(|entry| {
                let size = provide_uterm::recording::py_json_size(&Value::Object(entry));
                u64::try_from(size).unwrap() + 1
            })
            .collect();
        let before_last: u64 = sizes.iter().rev().skip(1).sum();
        prop_assert!(sizes.len() == 1 || before_last < max_bytes);
    }
}
