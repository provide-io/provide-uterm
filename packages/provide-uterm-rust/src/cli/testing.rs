// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Shared by the unit tests of this module.

use serde_json::Value;

/// A file of the TypeScript port's corpus, read in place.
pub(super) fn golden(name: &str) -> Value {
    let directory = concat!(env!("CARGO_MANIFEST_DIR"), "/../provide-uterm-ts/testdata");
    let path = std::path::Path::new(directory).join(name);
    let text = std::fs::read_to_string(&path).expect("golden");
    crate::pycompat::loads(&text).expect("json")
}
