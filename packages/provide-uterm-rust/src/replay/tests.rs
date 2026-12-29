// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Unit tests ported from the Go `replay` package.

use std::cell::RefCell;
use std::path::PathBuf;
use std::rc::Rc;

use tempfile::TempDir;

use super::*;

type Shared<T> = Rc<RefCell<Vec<T>>>;

fn write_log(dir: &TempDir, lines: &[&str]) -> PathBuf {
    let path = dir.path().join("log.jsonl");
    std::fs::write(&path, format!("{}\n", lines.join("\n"))).expect("write");
    path
}

fn read_event(raw: &str) -> String {
    format!(
        r#"{{"event":"read","data":{{"raw_bytes_b64":"{}"}}}}"#,
        STANDARD.encode(raw)
    )
}

/// Options that record delays instead of sleeping and never block.
fn quiet() -> (ReplayOptions, Shared<Duration>, Shared<usize>) {
    let slept = Shared::default();
    let corrupt = Shared::default();
    let (s, c) = (Rc::clone(&slept), Rc::clone(&corrupt));
    let options = ReplayOptions {
        sleep: Box::new(move |d| s.borrow_mut().push(d)),
        on_corrupt_line: Box::new(move |_, line| c.borrow_mut().push(line)),
        prompt: Box::new(|_| Ok(())),
        ..ReplayOptions::default()
    };
    (options, slept, corrupt)
}

fn run(log: &Path, options: ReplayOptions) -> String {
    let mut out = Vec::new();
    replay_log(log, &mut out, options).expect("replay");
    String::from_utf8(out).expect("utf-8")
}

#[test]
fn rebuild_concatenates_reads() {
    let dir = TempDir::new().expect("tempdir");
    let (a, b) = (read_event("hello "), read_event("world"));
    let send = read_event("IGNORED").replace("\"read\"", "\"send\"");
    let log = write_log(
        &dir,
        &[
            r#"{"event":"log_start","data":{}}"#,
            "",
            &a,
            &send,
            &b,
            r#"{"event":"read","data":{}}"#,
            r#"{"event":"read","data":{"raw_bytes_b64":null}}"#,
            r#"{"event":"read"}"#,
        ],
    );
    let out = dir.path().join("raw.bin");
    rebuild_raw_stream(&log, &out).expect("rebuild");
    assert_eq!(std::fs::read(out).expect("read"), b"hello world");
}

#[test]
fn rebuild_errors() {
    let dir = TempDir::new().expect("tempdir");
    let out = dir.path().join("o");
    let missing = rebuild_raw_stream(dir.path().join("missing"), &out);
    assert!(matches!(missing, Err(ReplayError::Io(_))));
    let bad = write_log(&dir, &["{not json}"]);
    assert!(matches!(
        rebuild_raw_stream(&bad, &out),
        Err(ReplayError::Json { line: 1, .. })
    ));
    for value in [r#""!!!""#, "5"] {
        let line = format!(r#"{{"event":"read","data":{{"raw_bytes_b64":{value}}}}}"#);
        let log = write_log(&dir, &[&line]);
        assert!(matches!(
            rebuild_raw_stream(&log, &out),
            Err(ReplayError::Base64 { line: 1 })
        ));
    }
    let good = write_log(&dir, &[&read_event("x")]);
    let nowhere = dir.path().join("no").join("dir");
    assert!(rebuild_raw_stream(&good, nowhere).is_err());
}

#[test]
fn renders_frames_with_timing() {
    let dir = TempDir::new().expect("tempdir");
    let log = write_log(
        &dir,
        &[
            r#"{"event":"read","ts":10.0,"data":{"screen":"frame one"}}"#,
            "   ",
            r#"{"event":"send","ts":10.5,"data":{"keys":"x"}}"#,
            "not json at all",
            r#"{"event":"read","ts":12.0,"data":{"screen":"frame two"}}"#,
            r#"{"event":"read","ts":13.0,"data":{}}"#,
        ],
    );
    let (mut options, slept, corrupt) = quiet();
    options.speed = 2.0;
    let out = run(&log, options);
    assert_eq!(out, "\x1b[2J\x1b[Hframe one\x1b[2J\x1b[Hframe two");
    assert_eq!(*slept.borrow(), [Duration::from_secs(1)]);
    assert_eq!(*corrupt.borrow(), [4]);
}

#[test]
fn step_mode_prompts_instead_of_sleeping() {
    let dir = TempDir::new().expect("tempdir");
    let log = write_log(
        &dir,
        &[
            r#"{"event":"read","ts":1.0,"data":{"screen":"a"}}"#,
            r#"{"event":"read","ts":9.0,"data":{"screen":"b"}}"#,
        ],
    );
    let prompts: Shared<String> = Shared::default();
    let seen = Rc::clone(&prompts);
    let (mut options, slept, _) = quiet();
    options.step = true;
    options.prompt = Box::new(move |p| {
        seen.borrow_mut().push(p.to_owned());
        Ok(())
    });
    run(&log, options);
    assert_eq!(*prompts.borrow(), ["-- next --", "-- next --"]);
    assert!(slept.borrow().is_empty());

    let (mut options, _, _) = quiet();
    options.step = true;
    options.prompt = Box::new(|_| Err(io::ErrorKind::BrokenPipe.into()));
    assert!(replay_log(&log, &mut Vec::new(), options).is_err());
}

#[test]
fn custom_events_and_speed_clamp() {
    let dir = TempDir::new().expect("tempdir");
    let log = write_log(
        &dir,
        &[
            r#"{"event":"screen","ts":1.0,"data":{"screen":"s1"}}"#,
            r#"{"event":"custom","ts":2.0,"data":{"screen":"c1"}}"#,
            r#"{"event":"custom","ts":3.0,"data":{"screen":"c2"}}"#,
        ],
    );
    let (mut options, slept, _) = quiet();
    options.events = vec!["custom".to_owned()];
    options.speed = 1e6;
    let out = run(&log, options);
    assert!(!out.contains("s1") && out.contains("c2"));
    assert_eq!(*slept.borrow(), [Duration::from_millis(10)]);
}

struct FailWriter;

impl Write for FailWriter {
    fn write(&mut self, _: &[u8]) -> io::Result<usize> {
        Err(io::ErrorKind::BrokenPipe.into())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

#[test]
fn delays_and_line_lengths_are_bounded() {
    let dir = TempDir::new().expect("tempdir");
    let log = write_log(
        &dir,
        &[
            r#"{"event":"read","ts":0,"data":{"screen":"a"}}"#,
            r#"{"event":"read","ts":1e300,"data":{"screen":"b"}}"#,
        ],
    );
    let (options, slept, _) = quiet();
    run(&log, options);
    assert_eq!(*slept.borrow(), [MAX_FRAME_DELAY]);

    let file = File::create(&log).expect("create");
    file.set_len(MAX_LINE_BYTES + 1).expect("grow");
    let got = replay_log(&log, &mut Vec::new(), quiet().0);
    assert!(matches!(got, Err(ReplayError::TooLarge { line: 1 })));
}

#[test]
fn missing_file_and_write_errors() {
    let dir = TempDir::new().expect("tempdir");
    let missing = dir.path().join("missing");
    assert!(replay_log(missing, &mut Vec::new(), ReplayOptions::default()).is_err());
    let log = write_log(
        &dir,
        &[r#"{"event":"read","ts":1.0,"data":{"screen":"x"}}"#],
    );
    assert!(replay_log(&log, &mut FailWriter, quiet().0).is_err());
    // The default corrupt-line handler only logs.
    let corrupt = write_log(&dir, &["{"]);
    assert_eq!(run(&corrupt, ReplayOptions::default()), "");
}

#[test]
fn corrupt_record_diagnostics_keep_the_line_but_not_the_filename() {
    use crate::testlog::logged;

    logged("");
    super::warn_corrupt_line(std::path::Path::new("private-replay-location"), 68907);
    let lines = logged("replay_log");
    assert!(lines.iter().any(|line| line.contains("68907")));
    assert_eq!(logged("private-replay-location").len(), 0);
}
