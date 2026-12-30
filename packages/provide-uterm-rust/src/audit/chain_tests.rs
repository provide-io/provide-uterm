// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

use std::cell::{Cell, RefCell};
use std::io;
use std::path::PathBuf;
use std::sync::Arc;

use proptest::prelude::*;
use serde_json::{json, Value};
use tempfile::TempDir;

use super::{write_line, AuditChain, AuditEvent, LogFile};
use crate::audit::{verify_audit_log, ExpectedHead, VerifyResult};
use crate::controlplane::memory::MemoryEngine;
use crate::controlplane::{Config, Engine};
use crate::hub::ManualClock;
use crate::pycompat::loads;

fn golden() -> Value {
    let golden = include_str!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../provide-uterm-ts/testdata/auditchain_golden.json"
    ));
    serde_json::from_str(golden).unwrap()
}

struct Log {
    root: TempDir,
    engine: Arc<MemoryEngine>,
}

impl Log {
    fn new() -> Self {
        Self {
            root: tempfile::tempdir().unwrap(),
            engine: Arc::new(MemoryEngine::new(Config::default())),
        }
    }

    /// What the last run left, by a row of the corpus.
    fn left(case: &Value) -> Self {
        let log = Self::new();
        if let Some(lines) = case["lines"].as_str() {
            std::fs::write(log.path(), lines).unwrap();
        }
        if let Some(head) = case["head"].as_array() {
            let hash = head[1].as_str().unwrap();
            let seq = head[0].as_i64().unwrap();
            log.engine.set_audit_head(seq, hash).unwrap();
            assert_eq!(log.engine.audit_head().unwrap().unwrap().seq, seq);
        }
        log
    }

    fn path(&self) -> PathBuf {
        self.root.path().join("audit.jsonl")
    }

    /// A writer as a server that has just started has it.
    fn chain(&self) -> AuditChain {
        let engine: Arc<dyn Engine> = Arc::<MemoryEngine>::clone(&self.engine);
        let clock = Arc::new(ManualClock::new(1_700_000_000.25));
        AuditChain::new(self.path(), clock, Some(engine))
    }

    fn verify(&self) -> VerifyResult {
        let head = self.engine.audit_head().unwrap();
        let head = head.map(|head| ExpectedHead {
            seq: head.seq.into(),
            hash: head.record_hash,
        });
        verify_audit_log(&self.path(), head.as_ref()).unwrap()
    }

    fn lines(&self) -> Vec<Value> {
        let text = std::fs::read_to_string(self.path()).unwrap();
        let lines = text.lines().map(|line| serde_json::from_str(line).unwrap());
        lines.collect()
    }
}

fn event(detail: Value) -> AuditEvent {
    AuditEvent {
        action: "test.event".to_owned(),
        principal: "al\u{ef}ce\n\u{2028}".to_owned(),
        tenant_id: None,
        session_id: "s1".to_owned(),
        session_tenant_id: Some("acme".to_owned()),
        source_ip: "127.0.0.1".to_owned(),
        detail,
    }
}

#[test]
fn a_chain_goes_on_where_the_last_server_left_it() {
    let log = Log::new();
    for start in 0..3 {
        let chain = log.chain();
        chain.resume().unwrap();
        for index in 0..2 {
            chain.append(&event(json!({"at": [start, index]}))).unwrap();
        }
        chain.checkpoint().unwrap();
        let verdict = log.verify();
        assert!(verdict.ok, "{verdict:?}");
        assert_eq!(verdict.head_seq, Some(i128::from(2 * start + 2)));
    }
    let last = log.lines().pop().unwrap();
    assert_eq!(last["ts"], json!(1_700_000_000.25));
    assert_eq!(last["principal"], "al\u{ef}ce\n\u{2028}");
    assert_eq!(last["detail"], json!({"at": [2, 1]}));
}

#[test]
fn nobody_has_to_resume_first() {
    let log = Log::new();
    log.chain().append(&event(json!({}))).unwrap();
    log.chain().append(&event(json!({}))).unwrap();
    let verdict = verify_audit_log(&log.path(), None).unwrap();
    assert_eq!((verdict.ok, verdict.count), (true, 2));
}

#[test]
fn a_first_start_leaves_nothing_behind() {
    let log = Log::new();
    let chain = log.chain();
    chain.resume().unwrap();
    // A head of nothing would make the next start look for its record.
    assert_eq!(log.engine.audit_head().unwrap(), None);
    assert!(!log.path().exists());
}

/// What a server finds when it starts, by the reference's corpus.
#[test]
fn a_start_is_alarmed_by_what_is_missing_only() {
    let golden = golden();
    let (startup, torn) = (&golden["startup"], &golden["torn"]);
    let (startup, torn) = (startup.as_array().unwrap(), torn.as_array().unwrap());
    assert_eq!((startup.len(), torn.len()), (15, 18));
    for case in startup.iter().chain(torn) {
        let log = Log::left(case);
        let found = log.chain().verified().unwrap();
        let alarm = found.alarm.map(|alarm| alarm.detail["reason"].clone());
        assert_eq!(json!(alarm), case["alarm"], "{}", case["name"]);
        assert_eq!(found.head.seq, case["resumed_seq"], "{}", case["name"]);
        assert_eq!(found.ahead, case["ahead"], "{}", case["name"]);
        let cut = case.get("cut").unwrap_or(&Value::Null);
        assert_eq!(json!(found.cut), *cut, "{}", case["name"]);
        if let Some(left) = case.get("log") {
            let log = std::fs::read_to_string(log.path()).unwrap();
            assert_eq!(log, *left, "{}", case["name"]);
        }
    }
}

/// The record that was cut off is named in the log, once.
#[test]
fn a_record_that_was_cut_off_is_on_record() {
    let golden = golden();
    let case = &golden["torn"][0];
    for resumes in [true, false] {
        let log = Log::left(case);
        for _ in 0..2 {
            let chain = log.chain();
            if resumes {
                chain.resume().unwrap();
            }
            chain.append(&event(json!({}))).unwrap();
        }
        let actions = log.lines().into_iter().skip(2);
        let actions: Vec<Value> = actions.map(|line| line["action"].clone()).collect();
        let want = ["audit.torn_record_cut", "test.event", "test.event"];
        assert_eq!(actions, want);
        assert_eq!(log.lines()[2]["detail"], json!({"text": case["cut"]}));
        let verdict = verify_audit_log(&log.path(), None).unwrap();
        assert_eq!((verdict.ok, verdict.count), (true, 5), "{verdict:?}");
    }
}

/// More than fits in anybody's buffer: whatever is written verifies, whole.
#[test]
fn a_long_record_is_one_like_any_other() {
    let log = Log::new();
    let text = "\u{e9}x".repeat(6 << 20);
    let chain = log.chain();
    for detail in [json!({"text": text}), json!({})] {
        chain.append(&event(detail)).unwrap();
    }
    chain.checkpoint().unwrap();
    assert!(std::fs::metadata(log.path()).unwrap().len() > 17 << 20);
    let verdict = log.verify();
    assert!(verdict.ok, "{verdict:?}");
    assert_eq!(log.lines()[0]["detail"]["text"], text);
    let found = log.chain().verified().unwrap();
    assert!(found.alarm.is_none() && found.cut.is_none());
    assert_eq!(found.head.seq, 2);
}

/// The beginning of a long one is found by its beginning, too.
#[test]
fn a_long_record_that_was_cut_off_is_cut_off_whole() {
    for length in [0, 1, 64 << 10, 17 << 20] {
        let log = Log::new();
        log.chain().append(&event(json!({}))).unwrap();
        let before = std::fs::read(log.path()).unwrap();
        let mut torn = b"{\"seq\":2,\"ts\":".to_vec();
        torn.extend(std::iter::repeat_n(b'1', length));
        std::fs::write(log.path(), [&before[..], &torn].concat()).unwrap();
        let found = log.chain().verified().unwrap();
        assert!(found.alarm.is_none(), "{length}");
        assert_eq!(found.cut.map(String::into_bytes), Some(torn));
        assert_eq!(std::fs::read(log.path()).unwrap(), before);
    }
}

/// Half a character is left by a write that stopped, other bytes are not.
#[test]
fn a_record_may_be_cut_off_inside_a_character() {
    let golden = golden();
    let cases = golden["torn_bytes"].as_array().unwrap();
    assert_eq!(cases.len(), 7);
    for case in cases {
        let bytes = |key: &str| hex::decode(case[key].as_str().unwrap()).unwrap();
        let log = Log::left(case);
        std::fs::write(log.path(), bytes("lines_hex")).unwrap();
        let found = log.chain().verified().unwrap();
        let alarm = found.alarm.map(|alarm| alarm.detail["reason"].clone());
        let name = &case["name"];
        assert_eq!(json!(alarm), case["alarm"], "{name}");
        assert_eq!(found.head.seq, case["resumed_seq"], "{name}");
        assert_eq!(json!(found.cut), case["cut"], "{name}");
        let left = std::fs::read(log.path()).unwrap();
        assert_eq!(left, bytes("log_hex"), "{name}");
    }
}

/// A value as the parser would have it if it went any deeper.
fn as_deep_as_it_is(text: &str) -> Value {
    loads(text).unwrap_or_else(|_| {
        let levels = text.matches('[').count();
        let leaf = text.trim_start_matches("{\"a\":").trim_end_matches('}');
        let leaf = loads(leaf.trim_matches(['[', ']'])).unwrap();
        json!({"a": (0..levels).fold(leaf, |value, _| json!([value]))})
    })
}

#[test]
fn a_record_is_written_as_in_the_reference() {
    let golden = golden();
    let cases = golden["written"].as_array().unwrap();
    assert_eq!(cases.len(), 10);
    for case in cases {
        let log = Log::new();
        let clock = Arc::new(ManualClock::new(case["ts"].as_f64().unwrap()));
        let text = |name: &str| case[name].as_str().unwrap();
        let recorded = AuditEvent {
            action: text("action").to_owned(),
            principal: loads(text("principal_json"))
                .unwrap()
                .as_str()
                .unwrap()
                .to_owned(),
            tenant_id: case["tenant_id"].as_str().map(str::to_owned),
            session_id: String::new(),
            session_tenant_id: case["session_tenant_id"].as_str().map(str::to_owned),
            source_ip: String::new(),
            detail: as_deep_as_it_is(text("detail_json")),
        };
        let chain = AuditChain::new(log.path(), clock, None);
        chain.append(&recorded).unwrap();
        assert!(verify_audit_log(&log.path(), None).unwrap().ok, "{case}");
        // The two clocks do not start at one time, which the hash covers.
        let mut wrote = log.lines().remove(0);
        let mut want: Value = serde_json::from_str(text("line")).unwrap();
        for record in [&mut wrote, &mut want] {
            let record = record.as_object_mut().unwrap();
            assert!(record.remove("mono_ns").is_some() && record.remove("record_hash").is_some());
        }
        assert_eq!(wrote, want, "{}", case["name"]);
    }
}

#[test]
fn a_real_log_discards_only_the_partial_tail_before_appending() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("audit.log");
    std::fs::write(&path, b"first\npartial").unwrap();
    let file = std::fs::OpenOptions::new()
        .append(true)
        .open(&path)
        .unwrap();
    let mut torn_at = Some(6);

    write_line(&file, &mut torn_at, "second\n").unwrap();

    assert_eq!(torn_at, None);
    assert_eq!(std::fs::read(&path).unwrap(), b"first\nsecond\n");
}

/// A file whose disk fails as it is told to.
#[derive(Default)]
struct Failing {
    data: RefCell<Vec<u8>>,
    writes: Cell<usize>,
    sync_fails: Cell<bool>,
    length_is_fixed: Cell<bool>,
}

impl LogFile for Failing {
    fn length(&self) -> io::Result<u64> {
        Ok(self.data.borrow().len() as u64)
    }

    fn write(&self, data: &[u8]) -> io::Result<()> {
        let taken = data.len().min(self.writes.get());
        self.data.borrow_mut().extend(&data[..taken]);
        if taken < data.len() {
            return Err(io::Error::other("the disk is full"));
        }
        Ok(())
    }

    fn sync(&self) -> io::Result<()> {
        if self.sync_fails.get() {
            return Err(io::Error::other("the disk is gone"));
        }
        Ok(())
    }

    fn cut(&self, length: u64) -> io::Result<()> {
        if self.length_is_fixed.get() {
            return Err(io::Error::other("the length is fixed"));
        }
        let length = usize::try_from(length).map_err(io::Error::other)?;
        self.data.borrow_mut().truncate(length);
        Ok(())
    }
}

/// Half of a record would make the rest unreadable, and one that may not be on
/// disk is not in the chain.
#[test]
fn a_record_that_fails_is_taken_back() {
    let file = Failing::default();
    file.writes.set(usize::MAX);
    let mut torn_at = None;
    let mut write = |line: &str| {
        let written = write_line(&file, &mut torn_at, line);
        let written = written.map_err(|error| error.to_string());
        let text = String::from_utf8(file.data.borrow().clone()).unwrap();
        (written.err().unwrap_or_default(), text)
    };
    let said = |error: &str, text: &str| (error.to_owned(), text.to_owned());
    assert_eq!(write("one\n"), said("", "one\n"));
    file.writes.set(2);
    assert_eq!(write("two\n"), said("the disk is full", "one\n"));
    file.writes.set(usize::MAX);
    file.sync_fails.set(true);
    assert_eq!(write("two\n"), said("the disk is gone", "one\n"));
    // Nothing is written behind a part that cannot be taken back.
    file.length_is_fixed.set(true);
    assert_eq!(write("two\n"), said("the disk is gone", "one\ntwo\n"));
    file.sync_fails.set(false);
    for _ in 0..2 {
        assert_eq!(write("two\n"), said("the length is fixed", "one\ntwo\n"));
    }
    file.length_is_fixed.set(false);
    assert_eq!(write("2\n"), said("", "one\n2\n"));
    assert_eq!(write("3\n"), said("", "one\n2\n3\n"));
}

/// The same on a disk: half of a line is taken out of the file itself.
#[test]
fn half_a_record_is_taken_out_of_the_file() {
    let mut file = tempfile::tempfile().unwrap();
    std::io::Write::write_all(&mut file, b"one\ntw").unwrap();
    let mut torn_at = Some(4);
    // What a chain appends to is open for appending.
    std::io::Seek::seek(&mut file, io::SeekFrom::Start(4)).unwrap();
    write_line(&file, &mut torn_at, "2\n").unwrap();
    std::io::Seek::rewind(&mut file).unwrap();
    let mut text = String::new();
    std::io::Read::read_to_string(&mut file, &mut text).unwrap();
    assert_eq!((text.as_str(), torn_at), ("one\n2\n", None));
}

/// Whoever put another file there meanwhile finds it as it was.
#[test]
fn a_shorter_file_is_not_made_longer() {
    let file = Failing::default();
    file.writes.set(usize::MAX);
    let mut torn_at = Some(5);
    write_line(&file, &mut torn_at, "one\n").unwrap();
    assert_eq!((file.data.take(), torn_at), (b"one\n".to_vec(), None));
}

/// Nothing is there to be taken back, so it matters not whether that works.
#[test]
fn a_file_without_the_torn_part_is_written_to() {
    let file = Failing::default();
    file.writes.set(usize::MAX);
    file.length_is_fixed.set(true);
    let mut torn_at = Some(0);
    write_line(&file, &mut torn_at, "one\n").unwrap();
    assert_eq!((file.data.take(), torn_at), (b"one\n".to_vec(), None));
}

/// The records a crash left behind the checkpoint are named once: the start
/// that finds them remembers the head they end in.
#[test]
fn a_crash_between_a_record_and_its_checkpoint_is_no_alarm() {
    let warned = |said: &str| crate::testlog::logged(said).len();
    let said = "audit_chain_ahead_of_checkpoint checkpoint_seq=2 head_seq=7:";
    assert_eq!(warned(said), 0);
    let log = Log::new();
    let chain = log.chain();
    for count in 0..7 {
        chain.append(&event(json!({}))).unwrap();
        if count == 1 {
            chain.checkpoint().unwrap();
        }
    }
    drop(chain);
    for _ in 0..2 {
        log.chain().resume().unwrap();
        assert_eq!(warned(said), 1);
        assert_eq!(log.engine.audit_head().unwrap().unwrap().seq, 7);
    }
    assert_eq!(warned("checkpoint_seq=7 head_seq=7:"), 0);
}

#[test]
fn a_chain_shows_which_file_it_writes() {
    let log = Log::new();
    let shown = format!("{:?}", log.chain());
    assert_eq!(
        shown,
        format!("AuditChain {{ path: {:?}, .. }}", log.path())
    );
}

/// Reference `resume_audit_chain`: the next record follows the last there is,
/// and the head that is known stays the later one.
#[test]
fn a_log_cut_short_is_written_on_and_still_found_out() {
    let log = Log::new();
    let chain = log.chain();
    for _ in 0..3 {
        chain.append(&event(json!({}))).unwrap();
    }
    chain.checkpoint().unwrap();
    let text = std::fs::read_to_string(log.path()).unwrap();
    let kept: Vec<&str> = text.lines().take(1).collect();
    std::fs::write(log.path(), kept.join("\n") + "\n").unwrap();

    let chain = log.chain();
    chain.resume().unwrap();
    chain.append(&event(json!({}))).unwrap();
    chain.checkpoint().unwrap();
    assert!(verify_audit_log(&log.path(), None).unwrap().ok);
    assert_eq!(log.engine.audit_head().unwrap().unwrap().seq, 3);
    assert!(!log.verify().ok);
}

#[cfg(unix)]
#[test]
fn only_the_owner_may_read_the_log_and_its_folder_is_left_alone() {
    use std::os::unix::fs::PermissionsExt as _;
    use std::path::Path;
    let mode = |path: &Path| path.metadata().unwrap().permissions().mode() & 0o777;
    let open = |path: &Path, mode| {
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode)).unwrap();
    };
    let log = Log::new();
    std::fs::write(log.path(), "").unwrap();
    open(&log.path(), 0o644);
    open(log.root.path(), 0o755);
    log.chain().append(&event(json!({}))).unwrap();
    assert_eq!(mode(&log.path()), 0o600);
    assert_eq!(mode(log.root.path()), 0o755);
}

#[test]
fn a_record_that_cannot_be_written_is_not_in_the_chain() {
    let log = Log::new();
    let chain = log.chain();
    chain.append(&event(json!({}))).unwrap();
    // Neither read nor written while a folder stands in its place.
    let aside = log.root.path().join("aside");
    std::fs::rename(log.path(), &aside).unwrap();
    std::fs::create_dir(log.path()).unwrap();
    assert!(chain.append(&event(json!({}))).is_err());
    assert!(log.chain().resume().is_err());
    std::fs::remove_dir(log.path()).unwrap();
    std::fs::rename(&aside, log.path()).unwrap();
    chain.append(&event(json!({}))).unwrap();
    let verdict = verify_audit_log(&log.path(), None).unwrap();
    assert_eq!((verdict.ok, verdict.count), (true, 2), "{verdict:?}");
}

/// Details a request supplies can be valid JSON that does not read back the
/// same. They must not make the log unreadable from there on.
#[test]
fn details_that_do_not_read_back_are_kept_as_text() {
    let log = Log::new();
    let chain = log.chain();
    let huge: Value = serde_json::from_str("{\"filter\": {\"older_than_s\": 1e400}}").unwrap();
    let deep = format!("{}1{}", "[".repeat(127), "]".repeat(127));
    let deep: Value = serde_json::from_str(&deep).unwrap();
    for detail in [huge, json!({ "filter": deep })] {
        chain.append(&event(detail)).unwrap();
    }
    chain.append(&event(json!({}))).unwrap();
    let verdict = verify_audit_log(&log.path(), None).unwrap();
    assert_eq!((verdict.ok, verdict.count), (true, 3), "{verdict:?}");
    let lines = log.lines();
    let text = lines[0]["detail"]["unrepresentable"].as_str().unwrap();
    assert!(text.contains("older_than_s"));
    assert!(lines[1]["detail"]["unrepresentable"].is_string());
}

fn detail() -> impl Strategy<Value = Value> {
    let leaf = prop_oneof![
        Just(Value::Null),
        any::<bool>().prop_map(Value::from),
        any::<i64>().prop_map(Value::from),
        any::<f64>().prop_map(Value::from),
        ".{0,12}".prop_map(Value::from),
    ];
    leaf.prop_recursive(3, 24, 4, |inner| {
        prop_oneof![
            prop::collection::vec(inner.clone(), 0..4).prop_map(Value::from),
            prop::collection::btree_map(".{0,6}", inner, 0..4)
                .prop_map(|map| map.into_iter().collect()),
        ]
    })
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(24))]
    #[test]
    fn whatever_is_recorded_verifies(details in prop::collection::vec(detail(), 1..6),
                                     who in ".{0,20}") {
        let log = Log::new();
        let chain = log.chain();
        for detail in &details {
            let mut event = event(detail.clone());
            event.principal.clone_from(&who);
            chain.append(&event).unwrap();
        }
        let verdict = verify_audit_log(&log.path(), None).unwrap();
        prop_assert!(verdict.ok, "{:?}", verdict);
        prop_assert_eq!(verdict.count, details.len());
    }
}
