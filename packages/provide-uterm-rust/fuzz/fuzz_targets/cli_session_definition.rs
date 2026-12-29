// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! A request that creates a session, and one that changes it. Whatever is
//! accepted has an id a recording can be kept under, and stays that session.

#![no_main]

use libfuzzer_sys::fuzz_target;
use provide_uterm::connectors::registered_types;
use provide_uterm::recording::{InMemoryStore, Store as _};
use provide_uterm::server::{create_definition, update_definition};
use provide_uterm::serverconfig::Visibility;
use serde_json::{Map, Value};

fuzz_target!(|input: (&[u8], &[u8])| {
    let object = |raw| serde_json::from_slice::<Map<String, Value>>(raw).ok();
    let (Some(payload), Some(changes)) = (object(input.0), object(input.1)) else {
        return;
    };
    let known = registered_types();
    let Ok(created) = create_definition(&payload, Visibility::Private, &known) else {
        return;
    };
    assert!(known.contains(&created.connector_type));
    let store = InMemoryStore::new();
    assert!(store
        .start_session(&created.session_id, &Map::new())
        .is_ok());
    assert!(matches!(update_definition(&created, &Map::new()), Ok(None)));
    if let Ok(Some(updated)) = update_definition(&created, &changes) {
        assert_eq!(updated.session_id, created.session_id);
        assert_eq!(updated.connector_type, created.connector_type);
        assert_eq!(updated.created_at, created.created_at);
    }
});
