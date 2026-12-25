// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! What a crash leaves at the end of an audit log. Reference
//! `cut_torn_record` and `end_last_line`.

use std::fs::{File, OpenOptions};
use std::io::{self, BufReader, Read as _, Seek as _, SeekFrom, Write as _};
use std::path::Path;

use serde::de::IgnoredAny;

use super::verify::{verify_lines, ChainVerifier, ExpectedHead, MAX_AUDIT_LINE_BYTES};
use crate::pycompat::spelled_out;

/// Makes the log at `path` one that can be written on, and returns the record
/// that was cut off, if there was one.
///
/// That is the beginning of the next record, without a line end, behind records
/// that verify and go through `checkpoint`. In any other log nothing but a line
/// end is missing: what is wrong with it is no crash of ours.
///
/// # Errors
///
/// When the file cannot be read or written.
pub(super) fn mend(path: &Path, checkpoint: Option<ExpectedHead>) -> io::Result<Option<Vec<u8>>> {
    let mut file = OpenOptions::new().read(true).write(true).open(path)?;
    let length = file.metadata()?.len();
    let last = last_line(&mut file, length)?;
    if last.as_ref().is_some_and(Vec::is_empty) {
        return Ok(None);
    }
    if let Some(last) = last {
        let end = length.saturating_sub(u64::try_from(last.len()).unwrap_or(length));
        if is_torn(&mut file, end, &last, checkpoint)? {
            file.set_len(end)?;
            file.sync_all()?;
            return Ok(Some(last));
        }
    }
    file.seek(SeekFrom::End(0))?;
    file.write_all(b"\n")?;
    file.sync_all()?;
    Ok(None)
}

/// What is behind the last line end; `None` if it is longer than any record.
fn last_line(file: &mut File, length: u64) -> io::Result<Option<Vec<u8>>> {
    let longest = u64::try_from(MAX_AUDIT_LINE_BYTES).unwrap_or(u64::MAX);
    let from = length.saturating_sub(longest);
    file.seek(SeekFrom::Start(from))?;
    let mut last = Vec::new();
    file.take(longest).read_to_end(&mut last)?;
    match last.iter().rposition(|byte| *byte == b'\n') {
        Some(end) => Ok(Some(last.split_off(end.saturating_add(1)))),
        None => Ok((from == 0).then_some(last)),
    }
}

/// Whether `last` is a part of the record that would follow the first `end`
/// bytes of the log.
fn is_torn(
    file: &mut File,
    end: u64,
    last: &[u8],
    checkpoint: Option<ExpectedHead>,
) -> io::Result<bool> {
    file.seek(SeekFrom::Start(0))?;
    let verifier = ChainVerifier::default().through(checkpoint);
    let before = verify_lines(BufReader::new(file.take(end)), verifier, None)?;
    let seq = before.head_seq.unwrap_or(0).saturating_add(1);
    let begin = format!("{{\"seq\":{seq},\"ts\":");
    let begins = last.iter().zip(begin.as_bytes()).all(|(a, b)| a == b);
    Ok(before.ok && begins && !is_json(last))
}

/// Whether `data` is whole, if not right; a part of an object never is.
fn is_json(data: &[u8]) -> bool {
    std::str::from_utf8(data)
        .is_ok_and(|text| serde_json::from_str::<IgnoredAny>(&spelled_out(text)).is_ok())
}
