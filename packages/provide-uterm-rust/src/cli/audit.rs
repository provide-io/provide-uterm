// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! `uterm audit verify`: checks a tamper-evident audit log.

use std::fmt::Display;
use std::path::PathBuf;

use clap::{Args, Subcommand};

use super::auditchain::{verify_audit_log, ExpectedHead, VerifyResult};
use super::{CliError, Console};

/// Arguments of `uterm audit`.
#[derive(Args)]
pub(super) struct AuditArgs {
    #[command(subcommand)]
    action: AuditAction,
}

#[derive(Subcommand)]
enum AuditAction {
    /// verify the hash chain of an audit log file
    ///
    /// Walk the audit log and confirm no record was inserted, deleted,
    /// reordered, or altered.
    Verify(VerifyArgs),
}

#[derive(Args)]
struct VerifyArgs {
    /// path to the JSONL audit log to verify
    #[arg(value_name = "PATH")]
    path: PathBuf,
    /// expected head sequence number (requires --expected-hash)
    #[arg(long, value_name = "N", allow_negative_numbers = true)]
    expected_seq: Option<i128>,
    /// expected head record hash (requires --expected-seq)
    #[arg(long, value_name = "HEX")]
    expected_hash: Option<String>,
}

fn or_none(value: Option<impl Display>) -> String {
    value.map_or_else(|| "None".to_owned(), |value| value.to_string())
}

fn report(result: &VerifyResult) -> String {
    match &result.reason {
        Some(reason) if !result.ok => {
            format!(
                "TAMPERED: {reason} at seq={}",
                or_none(result.first_bad_seq)
            )
        }
        _ => format!(
            "OK: {} records, head seq={} hash={}",
            result.count,
            or_none(result.head_seq),
            or_none(result.head_hash.as_deref())
        ),
    }
}

/// Runs `uterm audit`.
pub(super) async fn run_audit(args: AuditArgs, console: &Console) -> Result<(), CliError> {
    let AuditAction::Verify(args) = args.action;
    let head = match (args.expected_seq, args.expected_hash) {
        (None, None) => None,
        (Some(seq), Some(hash)) => Some(ExpectedHead { seq, hash }),
        _ => {
            return Err(CliError::Usage(
                "--expected-seq and --expected-hash must be given together".to_owned(),
            ));
        }
    };
    let shown = args.path.display().to_string();
    let result = tokio::task::spawn_blocking(move || verify_audit_log(&args.path, head.as_ref()))
        .await
        .map_err(|e| CliError::Failed(e.to_string()))?
        .map_err(|e| CliError::Failed(format!("cannot read {shown}: {e}")))?;
    console.line(&report(&result))?;
    if result.ok {
        Ok(())
    } else {
        Err(CliError::Reported)
    }
}
