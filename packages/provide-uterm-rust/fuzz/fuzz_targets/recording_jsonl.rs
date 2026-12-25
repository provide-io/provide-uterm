// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! The JSONL reader and the first-line instance check behind `LocalFileStore`,
//! fed whatever a recording file might hold.
#![no_main]

use libfuzzer_sys::fuzz_target;
use provide_uterm::recording::{LocalFileStore, Query, Store};

fuzz_target!(|data: &[u8]| {
    let dir = std::env::temp_dir().join(format!("uterm-fuzz-recording-{}", std::process::id()));
    if std::fs::create_dir_all(&dir).is_err() || std::fs::write(dir.join("s.jsonl"), data).is_err()
    {
        return;
    }
    let store = LocalFileStore::new(&dir);
    let _ = store.get_entries("s", &Query::default());
    let query = Query {
        limit: 3,
        offset: Some(1),
        event: Some("read".to_owned()),
    };
    let _ = store.get_entries("s", &query);
    let mut metadata = serde_json::Map::new();
    metadata.insert("instance".to_owned(), "i".into());
    let _ = store.start_session("s", &metadata);
    let _ = std::fs::remove_dir_all(&dir);
});
