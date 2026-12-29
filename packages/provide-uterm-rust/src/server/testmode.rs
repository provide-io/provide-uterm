// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! `UTERM_TEST_MODE`, which switches WebSocket authentication off.

use crate::serverauth::{Principal, Role};

/// The variable; only `1` turns the mode on.
pub const TEST_MODE_ENV: &str = "UTERM_TEST_MODE";

/// Logged at startup when the mode is on.
pub(super) const WARNING: &str = "WARNING: UTERM_TEST_MODE=1 — websocket authentication is \
DISABLED and an admin principal is minted for any session. For tests only; never run a \
production server this way.";

/// Whether the environment turns the mode on.
pub(super) fn enabled() -> bool {
    std::env::var(TEST_MODE_ENV).is_ok_and(|value| value == "1")
}

/// Whoever opens a WebSocket in test mode.
pub(super) fn principal() -> Principal {
    let mut principal = Principal::new("test-admin", [Role::Admin]);
    principal.scopes.insert("*".to_owned());
    principal
}
