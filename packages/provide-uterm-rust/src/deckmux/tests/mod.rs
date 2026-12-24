// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Ports of the Go `deckmux` unit tests.

mod identity;
mod presence;
mod primitives;
mod properties;
mod service;
mod transfer;

use serde_json::Value;

use super::protocol::Message;

/// A JSON object literal as a [`Message`].
fn obj(value: Value) -> Message {
    let serde_json::Value::Object(map) = value else {
        panic!("object literal");
    };
    map
}
