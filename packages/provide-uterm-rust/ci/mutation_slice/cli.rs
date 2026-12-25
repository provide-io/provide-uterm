// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! The part of `cli` the mutation gate builds: the audit chain verifier.

#[path = "../../src/cli/auditcanonical.rs"]
mod auditcanonical;
#[path = "../../src/cli/auditchain.rs"]
mod auditchain;
#[cfg(test)]
#[path = "../../src/cli/testing.rs"]
mod testing;

pub use auditchain::{parse_record, verify_audit_log, ChainVerifier, MAX_AUDIT_LINE_BYTES};
