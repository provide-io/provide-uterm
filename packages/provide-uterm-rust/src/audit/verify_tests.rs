// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

use std::io::Write as _;

use proptest::prelude::*;
use serde_json::{json, Value};

use super::super::canonical::{canonical_payload, compute_record_hash};
use super::{
    parse_record, verify_audit_log, verify_audit_log_through, verify_lines, verify_records,
    ChainVerifier, ExpectedHead, VerifyResult, GENESIS_HASH, HASH_KEY, MAX_NAMED_DEPTH,
    MAX_RECORD_DEPTH,
};

fn golden() -> Value {
    let path = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../provide-uterm-ts/testdata/auditchain_golden.json"
    );
    crate::pycompat::loads(&std::fs::read_to_string(path).unwrap()).unwrap()
}

fn chain(details: &[Value]) -> Vec<Value> {
    let mut prev = GENESIS_HASH.to_owned();
    let mut out = Vec::new();
    for (index, detail) in details.iter().enumerate() {
        let mut record = json!({
            "seq": index + 1, "ts": 1_700_000_000.5, "mono_ns": 5, "action": "a",
            "principal": "p", "tenant_id": null, "session_id": "s", "session_tenant_id": null,
            "source_ip": "", "detail": detail,
            "prev_hash": prev,
        });
        prev = compute_record_hash(&canonical_payload(record.as_object().unwrap()));
        record[HASH_KEY] = prev.clone().into();
        out.push(record);
    }
    out
}

fn log(records: &[Value]) -> String {
    records
        .iter()
        .fold(String::new(), |log, r| log + &r.to_string() + "\n")
}

fn verify(text: &str) -> VerifyResult {
    verify_lines(text.as_bytes(), ChainVerifier::default(), None).unwrap()
}

fn reason(result: &VerifyResult) -> &str {
    result.reason.as_deref().unwrap_or_default()
}

fn described(result: &VerifyResult) -> Value {
    json!({
        "ok": result.ok, "count": result.count, "head_seq": result.head_seq.map(small),
        "head_hash": result.head_hash, "reason": result.reason,
        "first_bad_seq": result.first_bad_seq.map(small),
    })
}

fn small(n: i128) -> i64 {
    i64::try_from(n).expect("small")
}

fn expected(value: &Value) -> Option<ExpectedHead> {
    Some(ExpectedHead {
        seq: value.get(0)?.as_i64()?.into(),
        hash: value.get(1)?.as_str()?.to_owned(),
    })
}

/// A log that a server finds at its start, with the head it remembers.
#[test]
fn a_log_may_go_on_after_a_checkpoint_it_came_to() {
    let golden = golden();
    let cases = golden["startup"].as_array().unwrap();
    assert_eq!(cases.len(), 15);
    let folder = tempfile::tempdir().unwrap();
    let path = folder.path().join("audit.jsonl");
    for case in cases.iter().filter(|case| case["head"][0] != 0) {
        let _ = std::fs::remove_file(&path);
        if let Some(lines) = case["lines"].as_str() {
            std::fs::write(&path, lines).unwrap();
        }
        let head = expected(&case["head"]);
        // A first start knows of no head, and no log is no failure of its.
        let is_first = head.is_none() && case["lines"].is_null();
        let result = verify_audit_log_through(&path, head).unwrap();
        if !is_first {
            assert_eq!(json!(result.reason), case["alarm"], "{}", case["name"]);
        }
        assert_eq!(result.ok, result.reason.is_none(), "{}", case["name"]);
        let resumed = result.head_seq.map_or(0, small);
        assert_eq!(resumed, case["resumed_seq"], "{}", case["name"]);
    }
}

#[test]
fn the_reference_corpus_verifies_as_the_reference_says() {
    let golden = golden();
    assert_eq!(golden["genesis"], GENESIS_HASH);
    let good = golden["chain"].as_array().unwrap();
    assert!(verify_records(good, None).ok);
    let cases = golden["verified"].as_array().unwrap();
    assert_eq!(cases.len(), 25);
    for case in cases {
        let records = case["records"].as_array().unwrap();
        let head = expected(&case["expected_head"]);
        for got in [
            verify_records(records, head.as_ref()),
            verify_lines(
                log(records).as_bytes(),
                ChainVerifier::default(),
                head.as_ref(),
            )
            .unwrap(),
        ] {
            assert_eq!(described(&got), case["result"], "{}", case["name"]);
        }
    }
}

#[test]
fn the_lines_of_the_corpus_verify_as_the_reference_says() {
    let golden = golden();
    let cases = golden["lines"].as_array().unwrap();
    assert_eq!(cases.len(), 14);
    for case in cases {
        let got = verify(case["text"].as_str().unwrap());
        assert_eq!(described(&got), case["result"], "{}", case["name"]);
    }
}

/// A log nobody can read in full gets a verdict all the same.
#[test]
fn what_cannot_be_read_is_judged_as_the_reference_judges_it() {
    let golden = golden();
    assert_eq!(golden["max_record_depth"], MAX_RECORD_DEPTH);
    let cases = golden["unreadable"].as_array().unwrap();
    assert_eq!(cases.len(), 16);
    for case in cases {
        let log = hex::decode(case["bytes_hex"].as_str().unwrap()).unwrap();
        let got = verify_lines(&log[..], ChainVerifier::default(), None).unwrap();
        assert_eq!(described(&got), case["result"], "{}", case["name"]);
    }
}

/// `depth` lists in one another, the innermost with `inside`.
fn nested(depth: usize, inside: &str) -> String {
    format!("{}{inside}{}", "[".repeat(depth), "]".repeat(depth))
}

/// Which of its faults a line is reported for: the fields it repeats are found
/// as it is parsed, the rest once it was.
#[test]
fn a_repeated_field_is_found_behind_what_cannot_be_read() {
    let twice = r#"{"a":1,"a":2}"#;
    let surrogates = r#"{"\ud800":1,"\uD800":2}"#;
    for repeated in [
        nested(MAX_RECORD_DEPTH + 1, twice),
        nested(MAX_NAMED_DEPTH - 1, twice),
        format!(r#"["\ud800",{twice}]"#),
        surrogates.to_owned(),
        // The fault comes after.
        format!("[{twice}"),
        format!("[{twice}}}"),
        format!("{twice}x"),
        format!("[{twice},nil"),
        format!("[\"\u{e9}\",{twice},\"\u{e9}\",x"),
    ] {
        let result = verify(&repeated);
        assert_eq!(
            reason(&result),
            "duplicate field on line 1",
            "{repeated:.99}"
        );
    }
    for unreadable in [
        nested(MAX_NAMED_DEPTH, twice),
        nested(MAX_RECORD_DEPTH + 1, ""),
        // More than a stack holds.
        nested(1_000_000, ""),
        // Three names, none of them the same.
        r#"{"\ud800":1,"\ud801":2,"\ufffd":3}"#.to_owned(),
        // The object that would repeat a name does not end.
        r#"{"a":1,"a":2"#.to_owned(),
        r#"{"a":1,"a":2,}"#.to_owned(),
        r#"{"a":1,"a":}"#.to_owned(),
        r#"{"a":1,"a":2]"#.to_owned(),
    ] {
        let result = verify(&unreadable);
        assert_eq!(reason(&result), "unparseable line 1", "{unreadable:.99}");
    }
    assert!(parse_record(&nested(MAX_RECORD_DEPTH, "")).is_some());
    let objects = |depth| format!("{}1{}", r#"{"a":"#.repeat(depth), "}".repeat(depth));
    assert!(parse_record(&objects(MAX_RECORD_DEPTH)).is_some());
    assert_eq!(parse_record(&objects(MAX_RECORD_DEPTH + 1)), None);
}

#[test]
fn the_canonical_form_is_the_reference_form() {
    let golden = golden();
    let first = &golden["chain"][0];
    let mut record = first.as_object().unwrap().clone();
    record.insert("detail".to_owned(), json!({"z": 1, "a": {"nested": true}}));
    record.insert("session_tenant_id".to_owned(), Value::Null);
    let canonical = String::from_utf8(canonical_payload(&record)).unwrap();
    assert_eq!(golden["canonical"], canonical);
}

#[test]
fn lines_end_as_in_a_text_file_and_blank_ones_do_not_count() {
    let records = chain(&[json!({}), json!({"n": 1}), json!(null)]);
    let text = log(&records);
    for text in [
        text.clone(),
        text.replace('\n', "\r\n"),
        text.replace('\n', "\r"),
        text.replace('\n', "\n \t\n\n"),
        text.trim_end().to_owned(),
    ] {
        let result = verify(&text);
        assert!(result.ok, "{result:?}");
        assert_eq!((result.count, result.head_seq), (3, Some(3)));
    }
    // A pair split between two reads is still one line end.
    let reader = std::io::BufReader::with_capacity(1, "{}\r\nx".as_bytes());
    assert_eq!(
        reason(&verify_lines(reader, ChainVerifier::default(), None).unwrap()),
        "unparseable line 2"
    );
}

#[test]
fn a_line_that_is_not_json_is_reported_by_number() {
    let first = log(&chain(&[json!({})]));
    for bad in [
        &b"nope"[..],
        b"{",
        b"{} {}",
        b"\xff\xfe",
        br#"{"a":"\ud800"}"#,
        b"NaN",
    ] {
        let text = [first.as_bytes(), b"\n", bad, b"\n"].concat();
        let result = verify_lines(&text[..], ChainVerifier::default(), None).unwrap();
        assert_eq!(reason(&result), "unparseable line 3");
        assert_eq!(
            (result.ok, result.count, result.first_bad_seq),
            (false, 1, Some(3))
        );
    }
}

#[test]
fn a_number_that_is_not_finite_is_none_wherever_it_is() {
    for text in ["1e999", "[0, 1e999]", r#"{"a": [{"b": -1e999}]}"#] {
        assert_eq!(parse_record(text), None, "{text}");
    }
    for text in ["1e99", "[0, 1.5]", r#"{"a": [{"b": -1e-999}]}"#] {
        assert!(parse_record(text).is_some(), "{text}");
    }
}

#[test]
fn there_is_no_line_after_the_last() {
    let mut lines = super::Lines {
        reader: &b"a\n\nb"[..],
    };
    for line in [Some(&b"a"[..]), Some(b""), Some(b"b"), None, None] {
        assert_eq!(lines.next().unwrap().as_deref(), line);
    }
}

#[test]
fn a_field_the_hash_does_not_cover_is_not_accepted() {
    let mut records = chain(&[json!({})]);
    let line = records[0].to_string();
    let twice = line.replacen('{', r#"{"principal":"mallory","#, 1);
    assert_eq!(reason(&verify(&twice)), "duplicate field on line 1");
    let nested = line.replacen(r#""detail":{}"#, r#""detail":{"a":1,"\u0061":1}"#, 1);
    assert_eq!(parse_record(&nested), None);
    records[0]["note"] = json!("not hashed");
    assert_eq!(reason(&verify_records(&records, None)), "malformed record");
}

#[test]
fn the_same_key_in_two_objects_is_fine() {
    let text = r#"{"a":{"b":":","c":["b","b",{"b":"\\"}]},"b":"a"}"#;
    assert!(parse_record(text).unwrap().is_object());
    assert_eq!(parse_record(r#"[{"k" : 1, "k" :2}]"#), None);
}

#[test]
fn values_that_are_not_records_are_malformed() {
    for text in [
        "1",
        "null",
        "[]",
        "\"x\"",
        "{}",
        r#"{"seq":1}"#,
        r#"{"seq":1.0}"#,
    ] {
        assert_eq!(reason(&verify(text)), "malformed record", "{text}");
    }
    assert_eq!(verify(r#"{"seq":7}"#).first_bad_seq, Some(7));
}

#[test]
fn a_sequence_has_an_end() {
    let mut record = chain(&[json!({})]).remove(0);
    for seq in [i128::MAX, i128::MIN] {
        record["seq"] = serde_json::from_str(&seq.to_string()).unwrap();
        let hash = compute_record_hash(&canonical_payload(record.as_object().unwrap()));
        record[HASH_KEY] = hash.into();
        let result = verify_records([&record, &record], None);
        assert_eq!(reason(&result), "non-contiguous sequence");
    }
}

#[test]
fn a_log_that_is_not_there_is_a_result_and_one_that_cannot_be_read_an_error() {
    let dir = tempfile::tempdir().unwrap();
    let missing = verify_audit_log(&dir.path().join("none"), None).unwrap();
    assert_eq!(
        (missing.ok, reason(&missing)),
        (false, "audit log not found")
    );
    assert!(verify_audit_log(dir.path(), None).is_err());
    let path = dir.path().join("audit.log");
    let mut file = std::fs::File::create(&path).unwrap();
    file.write_all(log(&chain(&[json!(1), json!(2)])).as_bytes())
        .unwrap();
    assert_eq!(verify_audit_log(&path, None).unwrap().count, 2);
}

fn details() -> impl Strategy<Value = Vec<Value>> {
    let leaf = prop_oneof![
        any::<i64>().prop_map(Value::from),
        any::<bool>().prop_map(Value::from),
        proptest::num::f64::NORMAL.prop_map(Value::from),
        ".{0,12}".prop_map(Value::from),
        Just(Value::Null),
    ];
    let value = leaf.prop_recursive(3, 16, 4, |inner| {
        prop_oneof![
            proptest::collection::vec(inner.clone(), 0..4).prop_map(Value::from),
            proptest::collection::btree_map(".{0,6}", inner, 0..4)
                .prop_map(|map| Value::Object(map.into_iter().collect())),
        ]
    });
    proptest::collection::vec(value, 2..8)
}

proptest! {
    #[test]
    fn a_written_chain_verifies_and_its_canonical_form_reads_back(details in details()) {
        let records = chain(&details);
        prop_assert!(verify(&log(&records)).ok);
        for record in &records {
            let mut fields = record.as_object().unwrap().clone();
            let canonical = canonical_payload(&fields);
            fields.remove(HASH_KEY);
            let back: Value = serde_json::from_slice(&canonical).unwrap();
            let back = back.as_object().unwrap();
            prop_assert_eq!(back.len(), fields.len());
            prop_assert_eq!(canonical_payload(back), canonical);
        }
    }

    #[test]
    fn any_change_to_the_records_is_noticed(
        details in details(),
        at in any::<prop::sample::Index>(),
        other in any::<prop::sample::Index>(),
        change in 0..5u8,
    ) {
        let records = chain(&details);
        let last = records.last().unwrap();
        let head = ExpectedHead {
            seq: records.len() as i128,
            hash: last[HASH_KEY].as_str().unwrap().to_owned(),
        };
        let mut changed = records.clone();
        let (at, other) = (at.index(records.len()), other.index(records.len()));
        match change {
            0 => drop(changed.remove(at)),
            1 => changed.swap(at, other),
            2 => changed.insert(at, records[other].clone()),
            3 => changed[at]["principal"] = json!("q"),
            _ => changed.truncate(at),
        }
        prop_assume!(changed != records);
        prop_assert!(!verify_records(&changed, Some(&head)).ok);
    }

    /// Any record is a checkpoint, and the end need not be the last of them.
    #[test]
    fn a_chain_goes_through_each_of_its_records_and_no_other(
        details in details(),
        at in any::<prop::sample::Index>(),
        cut in any::<prop::sample::Index>(),
    ) {
        let records = chain(&details);
        let (at, kept) = (at.index(records.len()), cut.index(records.len() + 1));
        let checkpoint = ExpectedHead {
            seq: records[at]["seq"].as_i64().unwrap().into(),
            hash: records[at][HASH_KEY].as_str().unwrap().to_owned(),
        };
        let through = |checkpoint: ExpectedHead, last: Option<&ExpectedHead>| {
            let mut verifier = ChainVerifier::default().through(Some(checkpoint));
            records[..kept].iter().for_each(|record| verifier.push(record));
            verifier.finish(last)
        };
        prop_assert_eq!(through(checkpoint.clone(), None).ok, at < kept);
        // To end in it is another question.
        prop_assert_eq!(through(checkpoint.clone(), Some(&checkpoint)).ok, at + 1 == kept);
        let elsewhere = ExpectedHead { seq: checkpoint.seq + 1, ..checkpoint.clone() };
        prop_assert!(!through(elsewhere, None).ok);
        let another = ExpectedHead { hash: GENESIS_HASH.to_owned(), ..checkpoint };
        prop_assert!(!through(another, None).ok);
    }

    #[test]
    fn no_text_makes_the_verifier_panic(text in any::<Vec<u8>>()) {
        prop_assert!(verify_lines(&text[..], ChainVerifier::default(), None).is_ok());
    }
}

/// Gives its pieces one read at a time, each after a read that a signal broke
/// off.
struct Interrupted<'a> {
    pieces: std::slice::Iter<'a, &'a [u8]>,
    ready: bool,
}

impl std::io::Read for Interrupted<'_> {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        self.ready = !self.ready;
        if self.ready {
            return Err(std::io::ErrorKind::Interrupted.into());
        }
        let piece = self.pieces.next().copied().unwrap_or_default();
        buf[..piece.len()].copy_from_slice(piece);
        Ok(piece.len())
    }
}

/// A read broken off by a signal is made again, wherever in a log it falls:
/// between the two halves of a line end, and at the end of the log too.
#[test]
fn an_interrupted_read_is_made_again() {
    let read = |pieces: &[&[u8]]| {
        let reader = std::io::BufReader::new(Interrupted {
            pieces: pieces.iter(),
            ready: false,
        });
        verify_lines(reader, ChainVerifier::default(), None).unwrap()
    };
    let result = read(&[b" ", b" \r", b"\n", b"not a record\n"]);
    assert_eq!(result.reason.as_deref(), Some("unparseable line 2"));
    assert!(read(&[b" \r", b"\n"]).ok);
    assert!(read(&[b" "]).ok);
    assert!(read(&[]).ok);
}
