// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Browser messages, one JSON object per line, from two connections.
#![no_main]

use std::sync::Arc;

use libfuzzer_sys::fuzz_target;
use provide_uterm::deckmux::{
    AnonConn, Broadcaster, DeckMuxError, DeckMuxPresence, Message, MAX_QUEUE_LENGTH,
};

struct Sink;

impl Broadcaster for Sink {
    fn broadcast(&self, _: &str, _: &Message) -> Result<(), DeckMuxError> {
        Ok(())
    }
}

fuzz_target!(|data: &[u8]| {
    let service = DeckMuxPresence::new(Arc::new(Sink));
    let connections = [AnonConn::default(), AnonConn::default()];
    for ws in &connections {
        assert!(service.on_browser_connect("w", ws, "viewer", None).is_ok());
    }
    for (line, ws) in data.split(|&b| b == b'\n').zip(connections.iter().cycle()) {
        let Ok(serde_json::Value::Object(msg)) = serde_json::from_slice(line) else {
            continue;
        };
        assert!(service.handle_message("w", ws, &msg, None).is_ok());
    }
    for user in service.get_presence_store("w").get_all() {
        // Each queued character displays as at most one glyph.
        assert!(user.queued_keys.chars().count() <= MAX_QUEUE_LENGTH);
    }
});
