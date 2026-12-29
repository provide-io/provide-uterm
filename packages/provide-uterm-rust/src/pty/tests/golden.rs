// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Replays the reference's connector corpus, which needs to say what each
//! read returned. The corpora over the public interface are in
//! `tests/pty_golden.rs`.

use std::collections::{BTreeMap, VecDeque};
use std::ffi::OsString;
use std::path::Path;
use std::pin::Pin;
use std::sync::Arc;
use std::task::{Context, Poll};

use serde_json::json;
use tokio::io::{AsyncRead, ReadBuf};

use super::*;
use crate::pty::connector::{read_loop, write_loop};
use crate::pty::{child_environment, Additions};

const GOLDEN: &str = concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../provide-uterm-ts/testdata/ptyconnector_golden.json"
);

fn golden() -> Value {
    serde_json::from_str(&std::fs::read_to_string(GOLDEN).unwrap()).unwrap()
}

fn cases<'a>(golden: &'a Value, key: &str, count: usize) -> &'a [Value] {
    let cases = golden[key].as_array().unwrap();
    assert_eq!(cases.len(), count, "{key}");
    cases
}

fn build(config: &Value) -> Result<PtyConnector, PtyError> {
    PtyConnector::new("s", "d", object(config.clone()))
}

fn untimed(frames: Vec<Frame>) -> Value {
    frames
        .into_iter()
        .map(|mut frame| {
            frame.remove("ts");
            Value::Object(frame)
        })
        .collect()
}

#[test]
fn configs() {
    let golden = golden();
    assert_eq!(golden["buffer_cap"], BUFFER_CAP);
    for case in cases(&golden, "configs", 21) {
        let name = &case["name"];
        match build(&case["config"]) {
            Err(err) => assert_eq!(err.to_string(), case["message"], "{name}"),
            Ok(connector) => {
                let snapshot = connector.snapshot();
                let (args, _, _, inject) = connector.parts();
                let state = json!({
                    "cols": snapshot["cols"],
                    "rows": snapshot["rows"],
                    "input_mode": connector.input_mode().as_str(),
                    "args": args,
                    "inject": inject,
                    "connected": connector.is_connected(),
                });
                assert_eq!(state, case["state"], "{name}");
            }
        }
    }
}

/// The corpus reads inside `poll`: one chunk each, unless held or gone. An
/// empty or failed read is the child's end.
#[test]
fn sessions() {
    for case in cases(&golden(), "sessions", 20) {
        let connector = build(&case["config"]).unwrap();
        connector.shared().attach();
        let mut chunks = case["chunks"].as_array().unwrap().iter();
        let mut flow_paused = false;
        for entry in case["log"].as_array().unwrap() {
            let step: Vec<_> = entry["step"].as_array().unwrap().iter().collect();
            let argument = || step[1].as_str().unwrap();
            let mut text = None;
            let frames = match step[0].as_str().unwrap() {
                "poll" => {
                    if connector.is_connected() && !flow_paused {
                        match chunks
                            .next()
                            .map(|chunk| chunk.as_str().unwrap_or_default())
                        {
                            None | Some("") => connector.shared().disconnect(),
                            Some(chunk) => connector.shared().feed(&latin1(chunk)),
                        }
                    }
                    connector.poll_messages()
                }
                "control" => {
                    match argument() {
                        "flow_pause" => flow_paused = true,
                        "flow_resume" => flow_paused = false,
                        _ => {}
                    }
                    connector.handle_control(argument())
                }
                "mode" => match connector.set_mode(argument()) {
                    Ok(frames) => frames,
                    Err(err) => {
                        text = Some(err.to_string());
                        vec![]
                    }
                },
                "clear" => connector.clear(),
                "snapshot" => vec![connector.snapshot()],
                "analysis" => {
                    text = Some(connector.analysis());
                    vec![]
                }
                other => panic!("step {other}"),
            };
            let at = format!("{} {}", case["name"], entry["step"]);
            if let Some(text) = text {
                let key = if step[0] == "mode" {
                    "error"
                } else {
                    "analysis"
                };
                assert_eq!(entry[key], text, "{at}");
                continue;
            }
            assert_eq!(untimed(frames), entry["messages"], "{at}");
            assert_eq!(connector.is_connected(), entry["connected"], "{at}");
            assert_eq!(connector.shared().buffer_len(), entry["buffer_len"], "{at}");
        }
    }
}

fn latin1(text: &str) -> Vec<u8> {
    text.chars().map(|c| u8::try_from(c).unwrap()).collect()
}

/// What a terminal still holds, one read each, and its end.
struct Reads(VecDeque<Vec<u8>>);

impl AsyncRead for Reads {
    fn poll_read(
        mut self: Pin<&mut Self>,
        _: &mut Context<'_>,
        into: &mut ReadBuf<'_>,
    ) -> Poll<std::io::Result<()>> {
        into.put_slice(&self.0.pop_front().unwrap_or_default());
        Poll::Ready(Ok(()))
    }
}

/// A terminal that is held before what was typed finds it gone.
#[tokio::test]
async fn failed_writes() {
    for case in cases(&golden(), "failed_writes", 4) {
        let name = case["name"].as_str().unwrap();
        let connector = build(&json!({"command": "/bin/sh"})).unwrap();
        connector.shared().attach();
        connector.handle_control("flow_pause");
        let left = case["left"].as_array().unwrap().iter();
        let left = Reads(left.map(|read| latin1(read.as_str().unwrap())).collect());
        let had_output = !left.0.is_empty();
        let reading = read_loop(
            Arc::clone(connector.shared()),
            left,
            None,
            std::future::pending(),
        );
        let (terminal, program) = tokio::io::duplex(64);
        drop(program);
        let writing = write_loop(Arc::clone(connector.shared()), terminal);
        let typing = async {
            if case["flow_paused"] == false {
                connector.handle_control("flow_resume");
            }
            connector.handle_input("x");
        };
        soon(async { tokio::join!(reading, writing, typing) }).await;
        assert_eq!(connector.is_connected(), case["connected"], "{name}");
        let shown = Value::Object({
            let mut frame = connector.snapshot();
            frame.remove("ts");
            frame
        });
        assert_eq!(json!([shown]), case["messages"], "{name}");
        // Told by the next poll here, the reading being a task of its own.
        let polled = untimed(connector.poll_messages());
        let want = if had_output {
            &case["messages"]
        } else {
            &case["polled_after"]
        };
        assert_eq!(&polled, want, "{name}");
        assert_eq!(
            untimed(connector.poll_messages()),
            case["polled_after"],
            "{name}"
        );
    }
}

/// With a real child: `cat` on a raw terminal repeats what was written.
#[tokio::test]
async fn inputs() {
    for case in cases(&golden(), "inputs", 5) {
        let name = &case["name"];
        let gone = case["writes_fail"] == true;
        let script = if gone {
            "true"
        } else {
            "stty raw; echo ready; exec cat"
        };
        let connector = build(&json!({"command": "/bin/sh", "args": ["-c", script]})).unwrap();
        connector.start().await.unwrap();
        if gone {
            until(|| (!connector.is_connected()).then_some(())).await;
        } else {
            until(|| {
                connector.snapshot()["screen"]
                    .as_str()?
                    .contains("ready")
                    .then_some(())
            })
            .await;
        }
        connector.clear();
        if case["paused"] == true {
            connector.handle_control("pause");
        }
        let frames = connector.handle_input(case["data"].as_str().unwrap());
        assert_eq!(kinds(&frames), ["snapshot 80x24"], "{name}");
        assert_eq!(connector.is_connected(), case["connected"], "{name}");
        connector.handle_control("resume");
        let written = case["written"].as_array().unwrap();
        let written: String = written.iter().map(|text| text.as_str().unwrap()).collect();
        until(|| (connector.snapshot()["screen"] == written).then_some(())).await;
        connector.stop().await;
    }
}

#[test]
fn environments() {
    let vars = |value: &Value| -> BTreeMap<String, String> {
        serde_json::from_value(value.clone()).unwrap()
    };
    let os = |vars: BTreeMap<String, String>| -> BTreeMap<OsString, OsString> {
        vars.into_iter()
            .map(|(k, v)| (k.into(), v.into()))
            .collect()
    };
    for case in cases(&golden(), "environments", 12) {
        let user = case["user"].as_object().map(|user| ResolvedUser {
            uid: 1001,
            gid: 1001,
            home: user["home"].as_str().unwrap().into(),
            shell: user["shell"].as_str().unwrap().into(),
            name: user["name"].as_str().unwrap().into(),
        });
        let child = child_environment(
            os(vars(&case["server"])),
            Additions {
                pam: Some(&vars(&case["pam"])),
                user: user.as_ref(),
                configured: Some(&vars(&case["configured"])),
                capture_socket: case["capture_socket"].as_str(),
                capture_library: case["capture_library"].as_str().map(Path::new),
                darwin: case["platform"] == "darwin",
            },
        );
        assert_eq!(child, os(vars(&case["child"])), "{}", case["name"]);
    }
}
