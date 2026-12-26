// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Verifying a tamper-evident audit log. Reference
//! `provide.uterm.server.audit_chain`.
//!
//! Each record carries the hash of the one before it and a hash over its own
//! fields, so inserting, removing, reordering or altering a record breaks the
//! chain. Removing records from the end does not, which is what
//! [`ExpectedHead`] is for: the log has to end in it, or to have come to it.

use std::collections::HashSet;
use std::fs::File;
use std::io::{self, BufRead, BufReader, Read as _};
use std::path::Path;

use serde::de::{Deserialize, Deserializer, IgnoredAny, Visitor};
use serde_json::Value;
use subtle::ConstantTimeEq as _;

use super::canonical::{canonical_payload, compute_record_hash, HASH_KEY};
use crate::pycompat::strip;

/// The `prev_hash` of a chain's first record.
pub const GENESIS_HASH: &str = "0000000000000000000000000000000000000000000000000000000000000000";

/// The fields of a record, all of them required and no other allowed.
pub const RECORD_KEYS: [&str; 12] = [
    "seq",
    "ts",
    "mono_ns",
    "action",
    "principal",
    "tenant_id",
    "session_id",
    "session_tenant_id",
    "source_ip",
    "detail",
    "prev_hash",
    HASH_KEY,
];

/// How deep a line may nest, the record itself being 1.
pub const MAX_RECORD_DEPTH: usize = 64;

/// How deep names are compared, which bounds the memory a line can take.
const MAX_NAMED_DEPTH: usize = 1000;

const MALFORMED: &str = "malformed record";
const NON_CONTIGUOUS: &str = "non-contiguous sequence";
const BROKEN_LINK: &str = "broken hash link";
const ALTERED: &str = "record hash mismatch — content altered";
const HEAD_MISMATCH: &str = "head mismatch — log truncated or rolled back";
const NOT_FOUND: &str = "audit log not found";

/// A record a log must have, known from elsewhere: its last, or one that was.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExpectedHead {
    /// Its sequence number.
    pub seq: i128,
    /// Its hash.
    pub hash: String,
}

impl ExpectedHead {
    /// Whether the record with this number and hash is the one.
    fn is(&self, seq: i128, hash: &str) -> bool {
        self.seq == seq && hash.as_bytes().ct_eq(self.hash.as_bytes()).into()
    }
}

/// What verifying a chain found.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VerifyResult {
    /// Whether the chain holds.
    pub ok: bool,
    /// Records read, the bad one included.
    pub count: usize,
    /// The last record's sequence number, when every record was read.
    pub head_seq: Option<i128>,
    /// The last record's hash, when every record was read.
    pub head_hash: Option<String>,
    /// Where the chain breaks, or the line that holds no record.
    pub first_bad_seq: Option<i128>,
    /// Why the chain does not hold.
    pub reason: Option<String>,
}

impl VerifyResult {
    fn bad(count: usize, seq: Option<i128>, reason: impl Into<String>) -> Self {
        Self {
            ok: false,
            count,
            head_seq: None,
            head_hash: None,
            first_bad_seq: seq,
            reason: Some(reason.into()),
        }
    }
}

/// An integer as Python's `json` reads one: no fraction, no exponent.
fn integer(value: &Value) -> Option<i128> {
    match value {
        Value::Number(number) => number.to_string().parse().ok(),
        _ => None,
    }
}

/// Compares digests without telling how much of one was right.
fn same_digest(value: Option<&Value>, want: &str) -> bool {
    value
        .and_then(Value::as_str)
        .is_some_and(|got| got.as_bytes().ct_eq(want.as_bytes()).into())
}

/// Verifies a chain a record at a time.
#[derive(Debug, Clone)]
pub struct ChainVerifier {
    prev: String,
    next_seq: Option<i128>,
    count: usize,
    head: Option<(i128, String)>,
    /// A record the chain has yet to come to.
    checkpoint: Option<ExpectedHead>,
    failure: Option<VerifyResult>,
}

impl Default for ChainVerifier {
    fn default() -> Self {
        Self::new(GENESIS_HASH)
    }
}

impl ChainVerifier {
    /// A verifier for a chain that starts after `genesis`.
    #[must_use]
    pub fn new(genesis: &str) -> Self {
        Self {
            prev: genesis.to_owned(),
            next_seq: None,
            count: 0,
            head: None,
            checkpoint: None,
            failure: None,
        }
    }

    /// Has the chain go through `checkpoint`, a head it had once. Records may
    /// follow it, as they do after a crash that came before the next
    /// checkpoint.
    #[must_use]
    pub fn through(mut self, checkpoint: Option<ExpectedHead>) -> Self {
        self.checkpoint = checkpoint;
        self
    }

    /// Checks the next record. After the first bad one, records are only
    /// counted.
    pub fn push(&mut self, record: &Value) {
        self.count = self.count.saturating_add(1);
        if self.failure.is_none() {
            let broken = self.check(record).err();
            self.failure = broken.map(|(seq, reason)| VerifyResult::bad(self.count, seq, reason));
        }
    }

    /// Where the chain breaks at `record`, and how.
    fn check(&mut self, record: &Value) -> Result<(), (Option<i128>, &'static str)> {
        let Value::Object(record) = record else {
            return Err((None, MALFORMED));
        };
        let seq = record.get("seq").and_then(integer);
        let complete = record.len() == RECORD_KEYS.len()
            && RECORD_KEYS.iter().all(|key| record.contains_key(*key));
        let Some(number) = seq.filter(|_| complete) else {
            return Err((seq, MALFORMED));
        };
        if self.next_seq.is_some_and(|next| next != number) {
            return Err((seq, NON_CONTIGUOUS));
        }
        if !same_digest(record.get("prev_hash"), &self.prev) {
            return Err((seq, BROKEN_LINK));
        }
        let hash = compute_record_hash(&canonical_payload(record));
        if !same_digest(record.get(HASH_KEY), &hash) {
            return Err((seq, ALTERED));
        }
        // Past the largest number no record can follow.
        self.next_seq = Some(number.checked_add(1).unwrap_or(i128::MIN));
        self.prev.clone_from(&hash);
        self.checkpoint.take_if(|known| known.is(number, &hash));
        self.head = Some((number, hash));
        Ok(())
    }

    /// Records seen so far.
    #[must_use]
    pub fn count(&self) -> usize {
        self.count
    }

    /// The verdict, once every record was pushed. The chain must have come to
    /// the checkpoint, and end in `expected`, where there is one.
    #[must_use]
    pub fn finish(self, expected: Option<&ExpectedHead>) -> VerifyResult {
        if let Some(failure) = self.failure {
            return failure;
        }
        let (head_seq, head_hash) = self.head.unzip();
        let as_expected = self.checkpoint.is_none()
            && expected.is_none_or(|expected| {
                let last = head_seq.zip(head_hash.as_deref());
                last.is_some_and(|(seq, hash)| expected.is(seq, hash))
            });
        VerifyResult {
            ok: as_expected,
            count: self.count,
            first_bad_seq: head_seq.filter(|_| !as_expected),
            head_seq,
            head_hash,
            reason: (!as_expected).then(|| HEAD_MISMATCH.to_owned()),
        }
    }
}

/// Verifies records already parsed.
#[must_use]
pub fn verify_records<'a>(
    records: impl IntoIterator<Item = &'a Value>,
    expected: Option<&ExpectedHead>,
) -> VerifyResult {
    let mut verifier = ChainVerifier::default();
    records.into_iter().for_each(|record| verifier.push(record));
    verifier.finish(expected)
}

/// A JSON string as bytes. Unlike a `String` it can hold a lone surrogate.
#[derive(PartialEq, Eq, Hash)]
struct Name(Vec<u8>);

impl<'de> Deserialize<'de> for Name {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct Bytes;
        impl Visitor<'_> for Bytes {
            type Value = Name;

            fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                f.write_str("a string")
            }

            fn visit_bytes<E>(self, bytes: &[u8]) -> Result<Name, E> {
                Ok(Name(bytes.to_vec()))
            }
        }
        deserializer.deserialize_bytes(Bytes)
    }
}

/// Whether an object that ends in `json`, the start of a JSON text, names a key
/// twice. Decoders keep one of the two, and the hash covers only that one: the
/// other would be read by whoever looks at the file, and vouched for.
fn repeats_a_key(json: &[u8]) -> bool {
    // The names of each object that is open, and whether one came twice.
    let mut open: Vec<(HashSet<Name>, bool)> = Vec::new();
    let mut at = 0;
    while let Some(byte) = json.get(at) {
        at += 1;
        match byte {
            b'{' | b'[' if open.len() == MAX_NAMED_DEPTH => return false,
            // An array has no keys of its own, but its brackets must pair.
            b'{' | b'[' => open.push((HashSet::new(), false)),
            b'}' | b']' => {
                if open.pop().is_some_and(|(_, repeated)| repeated) {
                    return true;
                }
            }
            b'"' => {
                let start = at - 1;
                while let Some(byte) = json.get(at) {
                    at += 1;
                    match byte {
                        b'\\' => at += 1,
                        b'"' => break,
                        _ => {}
                    }
                }
                let after = json.get(at..).unwrap_or_default();
                let next = after.iter().find(|b| !b.is_ascii_whitespace());
                if next != Some(&b':') {
                    continue;
                }
                let key = json.get(start..at).map(serde_json::from_slice::<Name>);
                if let (Some((keys, repeated)), Some(Ok(key))) = (open.last_mut(), key) {
                    *repeated |= !keys.insert(key);
                }
            }
            _ => {}
        }
    }
    false
}

/// Whether `value` nests deeper than `levels`.
fn nests_deeper(value: &Value, levels: usize) -> bool {
    let Some(levels) = levels.checked_sub(1) else {
        return value.is_array() || value.is_object();
    };
    match value {
        Value::Array(items) => items.iter().any(|item| nests_deeper(item, levels)),
        Value::Object(fields) => fields.values().any(|field| nests_deeper(field, levels)),
        _ => false,
    }
}

/// Whether a number is one that JSON knows: `1e999` is infinite to who reads it.
fn is_finite(number: &serde_json::Number) -> bool {
    let text = number.to_string();
    // An integer may have any size.
    !text.contains(['.', 'e', 'E']) || text.parse::<f64>().is_ok_and(f64::is_finite)
}

/// Whether `value` has a number that is not finite.
fn has_infinity(value: &Value) -> bool {
    match value {
        Value::Number(number) => !is_finite(number),
        Value::Array(items) => items.iter().any(has_infinity),
        Value::Object(fields) => fields.values().any(has_infinity),
        _ => false,
    }
}

/// Why a line of a log holds no record. The text is the start of the reason.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
enum BadLine {
    #[error("unparseable line")]
    NotJson,
    #[error("duplicate field on line")]
    RepeatedField,
}

fn read_line(line: &str) -> Result<Value, BadLine> {
    // Not `pycompat::loads`, which reads a lone surrogate as U+FFFD: two texts
    // would then have one hash.
    let value = serde_json::from_str::<Value>(line);
    // The reference looks for repeated names while it parses. A text whose only
    // fault is what a `Value` cannot hold is JSON to it, one that breaks off is
    // read up to there.
    let fault = match value {
        Ok(_) => None,
        Err(_) => serde_json::from_str::<IgnoredAny>(line).err(),
    };
    let read = fault.filter(|fault| !fault.is_eof());
    let read = read.map_or(line.len(), |fault| fault.column().saturating_sub(1));
    if repeats_a_key(line.as_bytes().get(..read).unwrap_or_default()) {
        return Err(BadLine::RepeatedField);
    }
    value
        .ok()
        .filter(|value| !nests_deeper(value, MAX_RECORD_DEPTH) && !has_infinity(value))
        .ok_or(BadLine::NotJson)
}

/// Parses one line of a log; `None` if it is not JSON, names a field twice,
/// holds a lone surrogate or a number that is not finite, or nests deeper than
/// [`MAX_RECORD_DEPTH`].
#[must_use]
pub fn parse_record(line: &str) -> Option<Value> {
    read_line(line).ok()
}

/// Lines ending in `\n`, `\r\n` or `\r`, as Python's text mode splits them.
struct Lines<R> {
    reader: R,
}

impl<R: BufRead> Lines<R> {
    /// What can be read now, empty at the end. A read that a signal broke off
    /// is made again.
    fn available(&mut self) -> io::Result<&[u8]> {
        let ended = loop {
            match self.reader.fill_buf() {
                Ok(available) => break available.is_empty(),
                Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
                Err(e) => return Err(e),
            }
        };
        if ended {
            return Ok(&[]);
        }
        // Nothing was consumed, so this is the buffer just filled, not a read.
        self.reader.fill_buf()
    }

    fn next(&mut self) -> io::Result<Option<Vec<u8>>> {
        let mut line = Vec::new();
        loop {
            let available = self.available()?;
            if available.is_empty() {
                return Ok((!line.is_empty()).then_some(line));
            }
            let end = available.iter().position(|b| matches!(b, b'\n' | b'\r'));
            let taken = available.get(..end.unwrap_or(available.len()));
            line.extend_from_slice(taken.unwrap_or_default());
            let Some(end) = end else {
                let read = available.len();
                self.reader.consume(read);
                continue;
            };
            let carriage = available.get(end) == Some(&b'\r');
            self.reader.consume(end + 1);
            if carriage && self.available()?.first() == Some(&b'\n') {
                self.reader.consume(1);
            }
            return Ok(Some(line));
        }
    }
}

/// Verifies the JSON-lines log at `path`. Blank lines are skipped, and a line
/// that [`parse_record`] makes nothing of is reported before any break in the
/// chain ahead of it, as the reference parses the whole log first.
///
/// # Errors
///
/// When the log exists but cannot be read. One that does not exist is a
/// result.
pub fn verify_audit_log(path: &Path, expected: Option<&ExpectedHead>) -> io::Result<VerifyResult> {
    verify_file(path, ChainVerifier::default(), expected)
}

/// The same for a log that has to go through `checkpoint`, if there is one,
/// and may go on after it ([`ChainVerifier::through`]).
///
/// # Errors
///
/// When the file exists and cannot be read.
pub fn verify_audit_log_through(
    path: &Path,
    checkpoint: Option<ExpectedHead>,
) -> io::Result<VerifyResult> {
    verify_file(path, ChainVerifier::default().through(checkpoint), None)
}

fn verify_file(
    path: &Path,
    verifier: ChainVerifier,
    expected: Option<&ExpectedHead>,
) -> io::Result<VerifyResult> {
    let file = match File::open(path) {
        Ok(file) => file,
        Err(e) if e.kind() == io::ErrorKind::NotFound => {
            return Ok(VerifyResult::bad(0, None, NOT_FOUND));
        }
        Err(e) => return Err(e),
    };
    // As long as it is now: a log being written to has an end.
    let length = file.metadata()?;
    let length = if length.is_file() {
        length.len()
    } else {
        u64::MAX
    };
    verify_lines(BufReader::new(file.take(length)), verifier, expected)
}

pub(super) fn verify_lines(
    reader: impl BufRead,
    mut verifier: ChainVerifier,
    expected: Option<&ExpectedHead>,
) -> io::Result<VerifyResult> {
    let mut lines = Lines { reader };
    let mut number: i128 = 0;
    while let Some(line) = lines.next()? {
        number = number.saturating_add(1);
        let record = match std::str::from_utf8(&line).map(strip) {
            Ok("") => continue,
            Ok(text) => read_line(text),
            Err(_) => Err(BadLine::NotJson),
        };
        match record {
            Ok(record) => verifier.push(&record),
            Err(bad) => {
                let reason = format!("{bad} {number}");
                return Ok(VerifyResult::bad(verifier.count(), Some(number), reason));
            }
        }
    }
    Ok(verifier.finish(expected))
}

#[cfg(test)]
#[path = "verify_tests.rs"]
mod tests;
