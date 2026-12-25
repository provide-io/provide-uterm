// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Replays the shared corpora that cover `vnc`, and the filter's edges.

#![cfg(test)]

use std::io;
use std::pin::Pin;
use std::task::{Context, Poll};
use std::time::Duration;

use proptest::prelude::*;
use provide_uterm::policy::PolicyError;
use provide_uterm::vnc::{
    filter_rfb_input, PolicyEngine, Pressed, RelayPrincipal, StrictPolicyEngine, VncError,
    DEFAULT_UPDATE_DRIVE_INTERVAL, DRIVE_FBUR, DRIVE_HANDSHAKE_WAIT, MAX_CUT_TEXT,
};
use serde_json::Value;
use tokio::io::{AsyncWrite, AsyncWriteExt};

const VECTORS: &str = concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../provide-uterm-go/vnc/testdata/behavior_vectors.json"
);
const FILTER_GOLDEN: &str = concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../provide-uterm-ts/testdata/rfbfilter_golden.json"
);
const RELAY_GOLDEN: &str = concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../provide-uterm-ts/testdata/vncrelay_golden.json"
);
const HANDSHAKE: &[u8] = b"RFB 003.008\n\x01\x01";

fn read(path: &str) -> Value {
    serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap()
}

fn bytes(value: &Value) -> Vec<u8> {
    let items = value.as_array().unwrap().iter();
    items
        .map(|b| u8::try_from(b.as_u64().unwrap()).unwrap())
        .collect()
}

struct Fixed(bool);

impl PolicyEngine for Fixed {
    fn can_inject(&self, s: &str, l: &str, p: &str, r: &str) -> Result<(), PolicyError> {
        assert_eq!([s, l, p, r], ["s", "l", "p", "operator"]);
        self.0.then_some(()).ok_or(PolicyError::NoActiveLease)
    }

    fn can_perform(&self, _: &str, _: &str, _: bool, _: bool) -> Result<(), PolicyError> {
        panic!("the filter asks can_inject only");
    }
}

/// Records whole writes; fails on write number `fail_at` (from 1).
#[derive(Default)]
struct Sink {
    writes: Vec<Vec<u8>>,
    fail_at: Option<usize>,
}

impl AsyncWrite for Sink {
    fn poll_write(
        mut self: Pin<&mut Self>,
        _: &mut Context<'_>,
        buf: &[u8],
    ) -> Poll<io::Result<usize>> {
        if self.fail_at == Some(self.writes.len() + 1) {
            return Poll::Ready(Err(io::Error::other("write failed")));
        }
        self.writes.push(buf.to_vec());
        Poll::Ready(Ok(buf.len()))
    }

    fn poll_flush(self: Pin<&mut Self>, _: &mut Context<'_>) -> Poll<io::Result<()>> {
        Poll::Ready(Ok(()))
    }

    fn poll_shutdown(self: Pin<&mut Self>, _: &mut Context<'_>) -> Poll<io::Result<()>> {
        Poll::Ready(Ok(()))
    }
}

async fn filter(
    input: &[u8],
    allow: Option<bool>,
    fail_at: Option<usize>,
) -> (Result<(), VncError>, Vec<Vec<u8>>, u64) {
    let mut sink = Sink {
        fail_at,
        ..Sink::default()
    };
    let who = RelayPrincipal {
        session_id: "s",
        lease_id: "l",
        principal_id: "p",
        principal_role: "operator",
    };
    let policy = allow.map(Fixed);
    let policy = policy
        .as_ref()
        .map(|policy| policy as &(dyn PolicyEngine + Sync));
    let mut ready = 0;
    let result = filter_rfb_input(&mut sink, input, policy, &who, &Pressed::default(), || {
        ready += 1;
    })
    .await;
    (result, sink.writes, ready)
}

async fn check(input: &[u8], allow: Option<bool>, want: &Value, name: &str) {
    let (result, writes, ready) = filter(input, allow, None).await;
    // The reference's exception for each failure.
    let error = result.err().map(|err| match err {
        VncError::Io { ref source, .. } if source.kind() == io::ErrorKind::UnexpectedEof => {
            "EOFError"
        }
        VncError::UnsupportedSecurityType(_) | VncError::ClientMessage(_) => "ValueError",
        other => panic!("{name}: {other}"),
    });
    assert_eq!(error, want["error"].as_str(), "{name}");
    assert_eq!(ready, want["ready"].as_u64().unwrap(), "{name}");
    assert!(writes.concat() == bytes(&want["out"]), "{name}: output");
}

fn cut_text(declared: u32, sent: usize) -> Vec<u8> {
    [&[6, 0, 0, 0][..], &declared.to_be_bytes(), &vec![0; sent]].concat()
}

#[test]
fn policy_vectors_through_the_vnc_alias() {
    let vectors = read(VECTORS);
    let cases = vectors["policy_cases"].as_array().unwrap();
    assert_eq!(cases.len(), 48);
    for case in cases {
        let flag = |key: &str| case[key].as_bool().unwrap();
        let text = |key: &str| case[key].as_str().unwrap();
        let (owned, active) = (flag("lease_owned"), flag("session_active"));
        let got = StrictPolicyEngine.can_perform(text("op"), text("role"), owned, active);
        assert_eq!(
            got.err().map(|err| err.to_string()).as_deref(),
            case["error"].as_str(),
            "{case}"
        );
    }
}

#[tokio::test]
async fn filter_golden() {
    let golden = read(FILTER_GOLDEN);
    assert_eq!(golden["max_cut_text"], MAX_CUT_TEXT);
    let handshake = bytes(&golden["handshake"]);
    assert_eq!(handshake, HANDSHAKE);

    let streams = golden["streams"].as_array().unwrap();
    assert_eq!(streams.len(), 12);
    for stream in streams {
        let input = [&handshake[..], &bytes(&stream["body"])].concat();
        for (key, allow) in [
            ("allowed", Some(true)),
            ("refused", Some(false)),
            ("no_checker", None),
        ] {
            let name = format!("{} / {key}", stream["name"]);
            check(&input, allow, &stream[key], &name).await;
        }
    }

    // Inputs as gen_rfbfilter_golden.py builds them.
    let over = usize::try_from(MAX_CUT_TEXT).unwrap() + 1;
    let update = [&[3][..], &[0; 9]].concat();
    let after = |parts: &[&[u8]]| [HANDSHAKE, &parts.concat()].concat();
    let short = cut_text(MAX_CUT_TEXT + 1, 64);
    for (name, input) in [
        ("bad_security_type", b"RFB 003.008\n\x02\x01".to_vec()),
        ("unknown_message", after(&[&[99]])),
        ("short_message", after(&[&[4, 0, 0, 0]])),
        ("short_handshake", b"RFB 003.".to_vec()),
        ("oversized_clipboard", after(&[&short])),
        ("oversized_then_more", after(&[&short, &update])),
        (
            "oversized_fully_sent",
            after(&[&cut_text(MAX_CUT_TEXT + 1, over), &update]),
        ),
        (
            "clipboard_at_the_cap",
            after(&[&cut_text(MAX_CUT_TEXT, over - 1)]),
        ),
    ] {
        check(&input, Some(true), &golden[name], name).await;
    }
}

#[test]
fn relay_golden() {
    let golden = read(RELAY_GOLDEN);
    assert_eq!(bytes(&golden["drive_fbur"]), DRIVE_FBUR);
    let seconds = |key: &str| Duration::from_secs_f64(golden[key].as_f64().unwrap());
    assert_eq!(
        seconds("default_update_drive_interval_s"),
        DEFAULT_UPDATE_DRIVE_INTERVAL
    );
    assert_eq!(seconds("drive_handshake_wait_s"), DRIVE_HANDSHAKE_WAIT);
}

/// One of each message the filter knows.
fn messages() -> Vec<Vec<u8>> {
    vec![
        vec![0; 20],
        [&[2, 0, 0, 2][..], &[0; 8]].concat(),
        [&[3][..], &[0; 9]].concat(),
        [&[4][..], &[0; 7]].concat(),
        [&[5][..], &[0; 5]].concat(),
        cut_text(3, 3),
    ]
}

#[tokio::test]
async fn each_message_is_one_write_and_write_failures_propagate() {
    for message in messages() {
        let input = [HANDSHAKE, &message].concat();
        let (result, writes, _) = filter(&input, Some(true), None).await;
        result.unwrap();
        assert_eq!(writes.len(), 4);
        assert_eq!(writes[3], message);
        for fail_at in 1..=4 {
            let (result, writes, _) = filter(&input, Some(true), Some(fail_at)).await;
            assert!(result.unwrap_err().to_string().contains("write failed"));
            assert_eq!(writes.len(), fail_at - 1);
        }
    }
}

#[tokio::test]
async fn truncated_messages_are_errors() {
    for message in messages() {
        for cut in 1..message.len() {
            let input = [HANDSHAKE, &message[..cut]].concat();
            let (result, writes, _) = filter(&input, Some(true), None).await;
            assert!(matches!(result, Err(VncError::Io { .. })), "{message:?}");
            assert_eq!(writes.len(), 3, "nothing partial is forwarded");
        }
    }
}

fn block_on<T>(future: impl std::future::Future<Output = T>) -> T {
    tokio::runtime::Builder::new_current_thread()
        .enable_time()
        .build()
        .unwrap()
        .block_on(future)
}

#[tokio::test]
async fn nobody_holds_more_keys_than_can_be_remembered() {
    let press = |key: u16| {
        let [high, low] = key.to_be_bytes();
        [4, 1, 0, 0, 0, 0, high, low]
    };
    let mut input = HANDSHAKE.to_vec();
    // One twice, which is one key.
    for key in (0..256).chain([255, 256, 257]) {
        input.extend(press(key));
    }
    let who = RelayPrincipal {
        session_id: "s",
        lease_id: "l",
        principal_id: "p",
        principal_role: "operator",
    };
    let (pressed, mut sink) = (Pressed::default(), Sink::default());
    let policy = Fixed(true);
    let relayed = filter_rfb_input(&mut sink, &input[..], Some(&policy), &who, &pressed, || ());
    relayed.await.unwrap();
    assert_eq!(sink.writes.len(), 3 + 256 + 1);
    let mut sink = Sink {
        fail_at: Some(3),
        ..Sink::default()
    };
    assert!(pressed.let_go(&mut sink).await.is_err());
    // The one that failed is still held.
    let mut rest = Sink::default();
    assert!(pressed.let_go(&mut rest).await.unwrap());
    assert_eq!((sink.writes.len(), rest.writes.len()), (2, 254));
    assert_eq!(rest.writes[0], [4, 0, 0, 0, 0, 0, 0, 2]);
    assert!(!pressed.let_go(&mut rest).await.unwrap());
    assert_eq!(rest.writes.len(), 254);
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(128))]

    /// Without permission, only what reads the screen ever gets through.
    #[test]
    fn nothing_that_acts_is_forwarded_unpermitted(
        picks in proptest::collection::vec(0..6_usize, 0..12),
        noise in proptest::collection::vec(any::<u8>(), 0..16),
        allow in proptest::option::of(Just(false)),
    ) {
        let body: Vec<u8> = picks.iter().flat_map(|&i| messages()[i].clone()).collect();
        let input = [HANDSHAKE, &body, &noise].concat();
        let (_, writes, _) = block_on(filter(&input, allow, None));
        for write in &writes[3..] {
            prop_assert!(matches!(write[0], 0 | 2 | 3));
        }
    }

    /// With it, whole messages pass verbatim however the stream is split.
    #[test]
    fn permitted_messages_pass_verbatim(
        picks in proptest::collection::vec(0..6_usize, 0..12),
        chunk in 1..30_usize,
    ) {
        let body: Vec<u8> = picks.iter().flat_map(|&i| messages()[i].clone()).collect();
        let input = [HANDSHAKE, &body].concat();
        let who = RelayPrincipal {
            session_id: "s", lease_id: "l", principal_id: "p", principal_role: "operator",
        };
        let writes = block_on(async {
            let (mut peer, stream) = tokio::io::duplex(chunk);
            let sent = input.clone();
            tokio::spawn(async move { peer.write_all(&sent).await.unwrap(); });
            let mut sink = Sink::default();
            filter_rfb_input(&mut sink, stream, Some(&Fixed(true)), &who, &Pressed::default(), || ()).await.unwrap();
            sink.writes
        });
        prop_assert_eq!(writes.len(), 3 + picks.len());
        prop_assert_eq!(writes.concat(), input);
    }

    #[test]
    fn any_input_is_survived(input: Vec<u8>) {
        block_on(async { let _ = filter(&input, Some(true), None).await; });
    }
}
