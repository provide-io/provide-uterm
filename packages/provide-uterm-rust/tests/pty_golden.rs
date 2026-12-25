// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Replays the reference's PTY corpora in place: guards and user resolution,
//! the capture stream, PAM notifications, and the shared behaviour vectors.
//! The connector corpus is replayed in `src/pty/tests/golden.rs`.

// Helpers outside `#[test]` functions assert by panicking, as tests do.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::collections::BTreeMap;
use std::io;
use std::sync::Arc;

use provide_uterm::pty::*;
use serde_json::Value;

fn load(path: &str) -> Value {
    let path = format!("{}/../{path}", env!("CARGO_MANIFEST_DIR"));
    serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap()
}

fn cases<'a>(golden: &'a Value, key: &str, count: usize) -> &'a [Value] {
    let cases = golden[key].as_array().unwrap();
    assert_eq!(cases.len(), count, "{key}");
    cases
}

/// The corpora write bytes as Latin-1 text.
fn latin1(text: &Value) -> Vec<u8> {
    let text = text.as_str().unwrap();
    text.chars().map(|c| u8::try_from(c).unwrap()).collect()
}

fn message<T>(result: Result<T, impl std::fmt::Display>) -> Value {
    result.err().map(|err| err.to_string()).into()
}

fn string_map(value: &Value) -> BTreeMap<String, String> {
    value
        .as_object()
        .map(|map| {
            map.iter()
                .map(|(key, value)| (key.clone(), value.as_str().unwrap().into()))
                .collect()
        })
        .unwrap_or_default()
}

#[test]
fn guards() {
    type Check = fn(&str) -> Result<(), ValidationError>;
    let golden = load("provide-uterm-ts/testdata/ptyguards_golden.json");
    let checks: [(&str, usize, Check); 4] = [
        ("commands", 11, validate_command),
        ("usernames", 12, validate_username),
        ("services", 8, validate_service_name),
        ("socket_paths", 5, validate_socket_path),
    ];
    for (key, count, check) in checks {
        for case in cases(&golden, key, count) {
            let value = case["value"].as_str().unwrap();
            assert_eq!(
                message(check(value)),
                case["error"],
                "{key} {}",
                case["name"]
            );
        }
    }
    for case in cases(&golden, "envs", 10) {
        let env = match case["value"]["__generated__"].as_u64() {
            Some(count) => (0..count).map(|i| (format!("K{i}"), "v".into())).collect(),
            None => string_map(&case["value"]),
        };
        assert_eq!(
            message(validate_env(&env)),
            case["error"],
            "{}",
            case["name"]
        );
    }
}

struct Passwd(Vec<UserRecord>);

impl UserDatabase for Passwd {
    fn by_name(&self, name: &str) -> io::Result<Option<UserRecord>> {
        Ok(self.0.iter().find(|user| user.name == name).cloned())
    }

    fn by_uid(&self, uid: u32) -> io::Result<Option<UserRecord>> {
        Ok(self.0.iter().find(|user| user.uid == uid).cloned())
    }
}

fn user(name: &str, fields: &Value) -> ResolvedUser {
    let id = |key: &str| u32::try_from(fields[key].as_u64().unwrap()).unwrap();
    let text = |key: &str| fields[key].as_str().unwrap().to_owned();
    ResolvedUser {
        uid: id("uid"),
        gid: id("gid"),
        home: text("home"),
        shell: text("shell"),
        name: name.into(),
    }
}

#[test]
fn user_resolution() {
    let golden = load("provide-uterm-ts/testdata/ptyguards_golden.json");
    let passwd = golden["passwd"].as_object().unwrap();
    let passwd = Arc::new(Passwd(
        passwd.iter().map(|(name, row)| user(name, row)).collect(),
    ));
    for case in cases(&golden, "resolve", 30) {
        let name = &case["name"];
        let input = &case["case"];
        let id = |key: &str| input[key].as_u64().map(|id| u32::try_from(id).unwrap());
        let map = UidMap::with_database(
            string_map(&input["table"]),
            input["allow_root"] == true,
            passwd.clone(),
        );
        let opts = ResolveOpts {
            run_as: input["run_as"].as_str().map(Into::into),
            run_as_uid: id("run_as_uid"),
            run_as_gid: id("run_as_gid"),
        };
        match map.resolve(input["username"].as_str().unwrap(), &opts) {
            Err(err) => assert_eq!(err.to_string(), case["error"], "{name}"),
            Ok(resolved) => {
                assert_eq!(case["error"], Value::Null, "{name}");
                let want = &case["resolved"];
                assert_eq!(
                    resolved,
                    user(want["name"].as_str().unwrap(), want),
                    "{name}"
                );
            }
        }
    }
}

#[tokio::test]
async fn capture_streams() {
    let golden = load("provide-uterm-ts/testdata/ptycapture_golden.json");
    assert_eq!(golden["max_frame_bytes"], MAX_FRAME_BYTES);
    assert_eq!(golden["queue_maxsize"], QUEUE_MAX_SIZE);
    assert_eq!(golden["header_size"], HEADER_SIZE);
    assert_eq!(golden["socket_mode"], SocketMode::default().bits());
    let modes = [SocketMode::OwnerOnly, SocketMode::OwnerAndGroup].map(SocketMode::bits);
    assert_eq!(golden["socket_modes"], Value::from(modes.to_vec()));
    for (name, channel) in [
        ("stdout", CHANNEL_STDOUT),
        ("stdin", CHANNEL_STDIN),
        ("connect", CHANNEL_CONNECT),
        ("stats", CHANNEL_STATS),
        ("geometry", CHANNEL_GEOMETRY),
        ("input", CHANNEL_INPUT),
    ] {
        assert_eq!(golden["channels"][name], channel);
    }
    for case in cases(&golden, "streams", 16) {
        let stream = latin1(&case["stream"]);
        let mut rest = stream.as_slice();
        let queue = CaptureQueue::default();
        queue.ingest(&mut rest, None).await;
        let want = case["frames"].as_array().unwrap();
        assert_eq!(queue.len(), want.len(), "{}", case["name"]);
        for want in want {
            let frame = queue.try_pop().unwrap();
            assert_eq!(want["channel"], frame.channel, "{}", case["name"]);
            assert_eq!(latin1(&want["data"]), frame.data, "{}", case["name"]);
        }
    }
}

#[test]
fn capture_backpressure() {
    let golden = &load("provide-uterm-ts/testdata/ptycapture_golden.json")["backpressure"];
    let queue = CaptureQueue::default();
    for i in 0..golden["pushed"].as_u64().unwrap() {
        queue.push(CaptureFrame {
            data: i.to_string().into(),
            ..CaptureFrame::default()
        });
    }
    assert_eq!(golden["kept"], queue.len());
    let mut kept = Vec::new();
    while let Some(frame) = queue.try_pop() {
        kept.push(frame.data);
    }
    assert_eq!(kept.first(), Some(&latin1(&golden["first_kept"])));
    assert_eq!(kept.last(), Some(&latin1(&golden["last_kept"])));
}

/// The corpus predates the reference's longer line limit, so its `max_line`
/// is not compared; no line in it is between the two.
#[test]
fn pam_events() {
    let golden = load("provide-uterm-ts/testdata/pamevent_golden.json");
    assert_eq!(golden["socket_mode"], SocketMode::OwnerOnly.bits());
    for case in cases(&golden, "lines", 35) {
        let got = parse_event(&latin1(&case["line"]));
        let want = &case["event"];
        let Some(got) = got else {
            assert_eq!(*want, Value::Null, "{case}");
            continue;
        };
        let event = match got.event {
            PamEventKind::Open => "open",
            PamEventKind::Close => "close",
        };
        assert_eq!(want["event"], event, "{case}");
        assert_eq!(want["username"], got.username, "{case}");
        assert_eq!(want["tty"], got.tty, "{case}");
        assert_eq!(want["pid"], got.pid, "{case}");
        // A mode nobody defined is notify to every consumer.
        let capture = want["mode"] == "capture";
        assert_eq!(got.mode == PamMode::Capture, capture, "{case}");
        assert_eq!(
            want["capture_socket"],
            Value::from(got.capture_socket),
            "{case}"
        );
    }
}

/// Both copies: the source of truth and the one the Go port keeps.
#[tokio::test]
async fn behavior_vectors() {
    for path in [
        "provide-uterm-go/pty/testdata/behavior_vectors.json",
        "../spec/behavior_vectors.json",
    ] {
        let vectors = load(path);
        for case in cases(&vectors, "capture_geometry_frame", 11) {
            let frame = read_one(&case["frame"], CHANNEL_GEOMETRY).await;
            let size = &case["size"];
            let want = size.is_object().then(|| {
                let side = |key: &str| size[key].as_i64().unwrap();
                TerminalSize::new(side("cols"), side("rows")).unwrap()
            });
            assert_eq!(parse_geometry(&frame.data), want, "{}", case["name"]);
        }
        for case in cases(&vectors, "capture_input_frame", 6) {
            let frame = read_one(&case["frame"], CHANNEL_INPUT).await;
            assert_eq!(
                parse_input_path(&frame.data),
                case["path"].as_str(),
                "{}",
                case["name"]
            );
        }
    }
}

async fn read_one(frame: &Value, channel: u8) -> CaptureFrame {
    let bytes = hex::decode(frame.as_str().unwrap()).unwrap();
    let queue = CaptureQueue::default();
    queue.ingest(bytes.as_slice(), None).await;
    let frame = queue.try_pop().unwrap();
    assert_eq!(frame.channel, channel);
    assert!(queue.is_empty());
    frame
}
