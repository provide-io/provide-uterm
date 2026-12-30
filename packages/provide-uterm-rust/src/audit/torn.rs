// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! What a crash leaves at the end of an audit log. Reference
//! `cut_torn_record` and `end_last_line`.

use std::fs::{File, OpenOptions};
use std::io::{self, BufReader, Read as _, Seek as _, SeekFrom, Write as _};
use std::path::Path;

use serde::de::IgnoredAny;

use super::verify::{verify_lines, ChainVerifier, ExpectedHead};
use crate::pycompat::spelled_out;

/// How much is read at a time, from the end on, to find the last line.
const READ_BACK_BYTES: u64 = 64 * 1024;
// A zero-sized block would leave the reverse scan at the same offset forever.
const _: () = assert!(READ_BACK_BYTES > 0);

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
    if last.is_empty() {
        return Ok(None);
    }
    let end = length.saturating_sub(u64::try_from(last.len()).unwrap_or(length));
    if is_torn(&mut file, end, &last, checkpoint)? {
        file.set_len(end)?;
        file.sync_all()?;
        return Ok(Some(last));
    }
    file.seek(SeekFrom::End(0))?;
    file.write_all(b"\n")?;
    file.sync_all()?;
    Ok(None)
}

/// What is behind the last line end.
fn last_line(file: &mut File, length: u64) -> io::Result<Vec<u8>> {
    let mut last = Vec::new();
    let mut from = length;
    while from > 0 {
        let end = from;
        from = end.saturating_sub(READ_BACK_BYTES);
        debug_assert!(
            from < end,
            "each reverse read must move toward the file start"
        );
        file.seek(SeekFrom::Start(from))?;
        let mut before = Vec::new();
        file.take(end.saturating_sub(from))
            .read_to_end(&mut before)?;
        let line_end = before.iter().rposition(|byte| *byte == b'\n');
        // Turned round, so that a long line is not moved for each piece of it.
        let of_last = before.split_off(line_end.map_or(0, |at| at.saturating_add(1)));
        last.extend(of_last.into_iter().rev());
        if line_end.is_some() {
            break;
        }
    }
    last.reverse();
    Ok(last)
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
    Ok(before.ok && begins && may_go_on(last))
}

/// Whether `data` may be a part of an object that was written to here: no whole
/// JSON, and only its last character may be cut.
fn may_go_on(data: &[u8]) -> bool {
    match std::str::from_utf8(data) {
        Ok(text) => serde_json::from_str::<IgnoredAny>(&spelled_out(text)).is_err(),
        Err(error) => error.error_len().is_none(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scan_stops_in_the_block_containing_the_separator() -> io::Result<()> {
        for size in [65_535, 65_536] {
            let mut file = tempfile::tempfile()?;
            file.write_all(b"older\n")?;
            let tail = vec![b'x'; size];
            file.write_all(&tail)?;
            let length = file.stream_position()?;

            assert_eq!(last_line(&mut file, length)?, tail);
            // With the separator in the last block, the read ends at EOF.
            // Otherwise the second read ends where the last block started.
            let expected_position = if size == 65_535 { length } else { 6 };
            assert_eq!(file.stream_position()?, expected_position);
        }
        Ok(())
    }
}
