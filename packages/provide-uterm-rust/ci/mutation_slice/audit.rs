// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! The part of `audit` the mutation gate builds: the canonical form of a
//! record and the chain verifier. The writer is left out, since it needs the
//! control plane.

#[path = "../../src/audit/canonical.rs"]
mod canonical;
#[path = "../../src/audit/verify.rs"]
mod verify;

pub use canonical::{canonical_payload, compute_record_hash};
pub use verify::{
    parse_record, verify_audit_log, verify_audit_log_through, verify_records, ChainVerifier,
    ExpectedHead, VerifyResult, GENESIS_HASH, MAX_AUDIT_LINE_BYTES, RECORD_KEYS,
};
