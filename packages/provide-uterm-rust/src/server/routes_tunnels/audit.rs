// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! The audit trail's record of what the tunnel routes did.

use serde_json::Value;

use super::share::Credentials;
use crate::pycompat::{dumps, str_repr, DumpsOptions};
use crate::serverauth::Principal;

/// The reference's logger of the same purpose.
const LOGGER: &str = "uterm.audit";

/// Records that `principal` did `action` to a session. `detail` must hold no
/// credential.
pub(super) fn audit(
    action: &str,
    principal: &Principal,
    session_id: &str,
    caller: &Credentials,
    detail: &Value,
) {
    provide_telemetry::get_logger(Some(LOGGER)).info(&format!(
        "audit action={action} principal={} session_id={session_id} source_ip={} detail={}",
        // A subject comes from an identity provider and may hold anything.
        str_repr(&principal.subject_id),
        caller.source_ip(),
        dumps(detail, &DumpsOptions::WIRE),
    ));
}
