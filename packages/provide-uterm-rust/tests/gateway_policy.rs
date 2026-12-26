// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Who may connect and what a gateway believes: the `CPython` corpora for bind
//! addresses and connection limits, plus redirects and tokens.

#![cfg(test)]
// Reason: a test asserts by panicking, in its helpers as in its test functions.
#![allow(clippy::unwrap_used, clippy::panic)]

use std::net::IpAddr;
use std::time::Duration;

use proptest::prelude::*;
use provide_uterm::controlchannel::{encode_control_frame, encode_terminal_data};
use provide_uterm::gateway::*;
use serde_json::{json, Value};

const URL: &str = "wss://host.example/ws/terminal?x=1";

fn corpus(name: &str) -> Value {
    let path = format!(
        "{}/../provide-uterm-ts/testdata/{name}_golden.json",
        env!("CARGO_MANIFEST_DIR")
    );
    serde_json::from_str(&std::fs::read_to_string(&path).expect(&path)).expect(&path)
}

fn cases<'a>(doc: &'a Value, section: &str, want: usize) -> &'a [Value] {
    let cases = doc[section].as_array().unwrap();
    assert_eq!(cases.len(), want, "{section}");
    cases
}

/// The corpora record the SSH *transport*'s check, which is case-sensitive; the
/// gateway's is not. Everything else agrees.
#[test]
fn golden_loopback() {
    for (name, count) in [("sshpolicy", 18), ("sshserver", 13)] {
        let doc = corpus(name);
        for case in cases(&doc, "loopback", count) {
            let host = case["host"].as_str().unwrap();
            let want = case["loopback"].as_bool().unwrap() || host == "LOCALHOST";
            assert_eq!(is_loopback_bind_host(host), want, "{host}");
        }
    }
}

#[test]
fn loopback_hosts() {
    for host in [
        "127.0.0.1",
        "localhost",
        "::1",
        "[::1]",
        "127.5.5.5",
        " LocalHost ",
    ] {
        assert!(is_loopback_bind_host(host), "{host}");
    }
    for host in [
        "0.0.0.0",
        "192.168.1.1",
        "example.com",
        "",
        "::",
        "::ffff:10.0.0.1",
    ] {
        assert!(!is_loopback_bind_host(host), "{host}");
    }
}

#[test]
fn golden_connection_limit() {
    let doc = corpus("sshpolicy");
    let limit = &doc["per_ip_limit"];
    let max = usize::try_from(limit["limit"].as_u64().unwrap()).unwrap();
    let limiter = ConnectionLimiter::new(100, max);
    let mut slots = Vec::new();
    let mut seen = 0;
    for event in limit["events"].as_array().unwrap() {
        // The last event has no address, which a TCP connection always has.
        let Some(ip) = event["peer"][0].as_str() else {
            continue;
        };
        seen += 1;
        let slot = limiter.admit(ip.parse().unwrap());
        assert_eq!(slot.is_none(), event["rejected"].as_bool().unwrap());
        slots.extend(slot);
        let counts = event["counts"].as_object().unwrap();
        assert_eq!(limiter.tracked(), counts.len());
        for (ip, count) in counts {
            let got = limiter.count(ip.parse().unwrap());
            assert_eq!(Some(u64::try_from(got).unwrap()), count.as_u64());
        }
    }
    assert_eq!(seen, 4);
    slots.clear();
    assert_eq!(limiter.tracked(), 0);

    let doc = corpus("sshserver");
    let ip: IpAddr = "10.0.0.1".parse().unwrap();
    for case in cases(&doc, "connections", 10) {
        let number = |key: &str| usize::try_from(case[key].as_i64().unwrap().max(0)).unwrap();
        let limiter = ConnectionLimiter::new(1000, number("limit"));
        let held: Vec<_> = (0..number("existing"))
            .map_while(|_| limiter.admit(ip))
            .collect();
        let admitted = limiter.admit(ip).is_some();
        assert_eq!(admitted, case["allowed"].as_bool().unwrap(), "{case}");
        drop(held);
    }
}

#[test]
fn total_connections_are_limited() {
    let limiter = ConnectionLimiter::new(2, 2);
    let one = limiter.admit("10.0.0.1".parse().unwrap()).unwrap();
    // The same address, as an IPv6 listener reports it.
    let two = limiter.admit("::ffff:10.0.0.1".parse().unwrap()).unwrap();
    assert_eq!(limiter.count("10.0.0.1".parse().unwrap()), 2);
    assert_eq!(limiter.tracked(), 1);
    assert!(limiter.admit("10.0.0.2".parse().unwrap()).is_none());
    drop(one);
    assert_eq!(limiter.count("10.0.0.1".parse().unwrap()), 1);
    assert!(limiter.admit("10.0.0.2".parse().unwrap()).is_some());
    drop(two);
    assert_eq!(limiter.tracked(), 0);
}

#[test]
fn shared_redirect_paths() {
    let raw = std::fs::read_to_string("../../spec/gateway_redirects.json").unwrap();
    let doc: Value = serde_json::from_str(&raw).unwrap();
    for value in cases(&doc, "accepted", 4) {
        let path = value.as_str().unwrap();
        assert_eq!(
            apply_redirect(URL, path).unwrap(),
            format!("wss://host.example{path}")
        );
    }
    for value in cases(&doc, "rejected", 13) {
        assert_eq!(
            apply_redirect(URL, value.as_str().unwrap()),
            None,
            "{value}"
        );
    }
    let limit = usize::try_from(doc["max_bytes"].as_u64().unwrap()).unwrap();
    assert!(apply_redirect(URL, &format!("/{}", "a".repeat(limit - 1))).is_some());
    assert!(apply_redirect(URL, &format!("/{}", "é".repeat(limit / 2))).is_none());
}

#[test]
fn redirects() {
    for (path, want) in [
        ("/ws/game?room=5", Some("wss://host.example/ws/game?room=5")),
        ("/plain", Some("wss://host.example/plain")),
        ("", None),
        ("//evil.example/x", None),
        ("https://evil.example/x", None),
        ("relative/path", None),
        ("/x?next=https://evil.example/", None),
        ("/a b", None),
        ("/a\r\nHost: evil.example", None),
        ("/a#fragment", None),
        ("@evil.example/", None),
    ] {
        assert_eq!(apply_redirect(URL, path).as_deref(), want, "{path:?}");
    }
    let without_path = apply_redirect("ws://h:81?q", "/new");
    assert_eq!(without_path.as_deref(), Some("ws://h:81/new"));
    assert_eq!(apply_redirect("nonsense", "/new"), None);
    assert_eq!(apply_redirect("http://h/", "/new"), None);
    assert_eq!(
        apply_redirect(URL, &format!("/{}", "a".repeat(10_000))),
        None
    );
}

fn control(frame: &Value) -> String {
    encode_control_frame(frame.as_object().unwrap())
}

#[test]
fn upstream_events() {
    let token = |token: &str, id| UpstreamEvent::Token(ResumeToken::new(token, id).unwrap());
    let mut decoder = UpstreamDecoder::new(TextEncoding::Latin1);
    for (frame, want) in [
        (
            json!({"type": "session_token", "token": "abc", "player_id": 42}),
            Some(token("abc", Some(42))),
        ),
        (
            json!({"type": "session_token", "token": "abc", "player_id": 1.5}),
            Some(token("abc", None)),
        ),
        (
            json!({"type": "session_token", "token": 7, "player_id": "nope"}),
            Some(token("7", None)),
        ),
        (json!({"type": "session_token"}), None),
        (json!({"type": "session_token", "token": ""}), None),
        (json!({"type": "session_token", "token": {}}), None),
        (json!({"type": "resume_ok"}), Some(UpstreamEvent::ResumeOk)),
        (
            json!({"type": "resume_failed"}),
            Some(UpstreamEvent::ResumeFailed),
        ),
        (
            json!({"type": "redirect", "path": "/new"}),
            Some(UpstreamEvent::Redirect("/new".to_owned())),
        ),
        (json!({"type": "redirect", "path": ""}), None),
        (json!({"type": "redirect", "path": 1}), None),
        (json!({"type": "hello"}), None),
        (json!({"type": 1}), None),
        (json!({}), None),
    ] {
        let events = decoder.feed(&control(&frame)).unwrap();
        assert_eq!(events, Vec::from_iter(want), "{frame}");
    }
}

#[test]
fn upstream_text() {
    let mut decoder = UpstreamDecoder::new(TextEncoding::Latin1);
    let mixed = format!("a{}b", control(&json!({"type": "resume_ok"})));
    let data = |bytes: &[u8]| UpstreamEvent::Data(bytes.to_vec());
    assert_eq!(
        decoder.feed(&mixed).unwrap(),
        [data(b"a"), UpstreamEvent::ResumeOk, data(b"b")]
    );
    assert!(decoder.feed("\u{10}\u{2}00000002:{{").is_err());
    // A broken frame costs itself only.
    assert_eq!(decoder.feed("ok").unwrap(), [data(b"ok")]);

    for (encoding, want) in [
        (TextEncoding::Latin1, &b"\xe9?"[..]),
        (TextEncoding::Cp437, b"\x82\xdf"),
        (TextEncoding::Utf8, "\u{e9}\u{2580}".as_bytes()),
    ] {
        let mut decoder = UpstreamDecoder::new(encoding);
        let text = encode_terminal_data("\u{e9}\u{2580}");
        assert_eq!(decoder.feed(&text).unwrap(), [data(want)], "{encoding:?}");
    }
}

#[test]
fn token_records() {
    let parsed = |raw: &str| parse_token_record(raw).map(|t| (t.token().to_owned(), t.player_id()));
    let some = |token: &str, id| Some((token.to_owned(), id));
    for (raw, want) in [
        (
            r#"{"token": "abc", "player_id": 42}"#,
            some("abc", Some(42)),
        ),
        (" {\"token\": \"abc\"}\n", some("abc", None)),
        (r#"{"token": ""}"#, None),
        (r#"{"token": 7}"#, None),
        (r#"{"player_id": 7}"#, None),
        ("[1]", None),
        ("", None),
        // As older gateways wrote it.
        ("legacy-token\n", some("legacy-token", None)),
        // Cut short.
        (r#"{"token": "ab"#, None),
        ("two words", None),
    ] {
        assert_eq!(parsed(raw), want, "{raw}");
    }
    let secret = ResumeToken::new("hunter2", Some(1)).unwrap();
    assert!(!format!("{secret:?}").contains("hunter2"));
    assert!(ResumeToken::new(&"x".repeat(100_000), None).is_none());
}

#[tokio::test]
async fn token_files() {
    let dir = tempfile::tempdir().unwrap();
    let file = TokenFile::new(&dir.path().join("sub/token"));
    assert_eq!(file.load().await, None);
    let token = ResumeToken::new("abc", Some(3)).unwrap();
    file.save(&token).await;
    assert_eq!(file.load().await, Some(token.clone()));
    let shorter = ResumeToken::new("x", None).unwrap();
    file.save(&shorter).await;
    assert_eq!(file.load().await, Some(shorter));
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        let mode = |p: &std::path::Path| p.metadata().unwrap().permissions().mode() & 0o777;
        assert_eq!(mode(file.path()), 0o600);
        assert_eq!(mode(file.path().parent().unwrap()), 0o700);
        // Saving over a file somebody else can read leaves no trace in it.
        let loose = std::fs::Permissions::from_mode(0o644);
        std::fs::set_permissions(file.path(), loose.clone()).unwrap();
        file.save(&token).await;
        assert_eq!(mode(file.path()), 0o600);
        // Nor does it stay one that they can.
        std::fs::set_permissions(file.path(), loose).unwrap();
        assert_eq!(file.load().await, Some(token.clone()));
        assert_eq!(mode(file.path()), 0o600);
    }
    let left = std::fs::read_dir(file.path().parent().unwrap()).unwrap();
    assert_eq!(left.count(), 1, "no temporary files");
    file.delete().await;
    assert_eq!(file.load().await, None);
    file.delete().await;

    // A directory is no token, and too long a file neither.
    let taken = TokenFile::new(dir.path());
    taken.save(&token).await;
    assert_eq!(taken.load().await, None);
    std::fs::write(file.path(), "x".repeat(70_000)).unwrap();
    assert_eq!(file.load().await, None);
}

fn telnet(change: impl FnOnce(&mut TelnetGatewayOptions)) -> Result<TelnetWsGateway, String> {
    let mut options = TelnetGatewayOptions::default();
    change(&mut options);
    TelnetWsGateway::new(URL, options).map_err(|e| e.to_string())
}

type Change = fn(&mut TelnetGatewayOptions, Duration);

#[test]
fn options_are_validated() {
    telnet(|_| {}).unwrap();
    let day = Duration::from_secs(86_400);
    let cases: [(&str, Change); 10] = [
        ("max_connections", |o, _| o.limits.max_connections = 0),
        ("max_connections_per_ip", |o, _| {
            o.limits.max_connections_per_ip = usize::MAX;
        }),
        ("max_message_bytes", |o, _| o.limits.max_message_bytes = 0),
        ("idle_timeout", |o, _| {
            o.limits.idle_timeout = Duration::ZERO;
        }),
        ("write_timeout", |o, day| o.limits.write_timeout = day),
        ("connect_timeout", |o, day| o.limits.connect_timeout = day),
        ("max_reconnects", |o, _| {
            o.upstream.max_reconnects = u32::MAX;
        }),
        ("max_redirects", |o, _| o.upstream.max_redirects = u32::MAX),
        ("reconnect_delay", |o, day| o.upstream.reconnect_delay = day),
        ("iac_negotiate_timeout", |o, day| {
            o.iac_negotiate_timeout = day;
        }),
    ];
    for (name, change) in cases {
        let error = telnet(|options| change(options, day)).unwrap_err();
        assert!(
            error.starts_with(&format!("invalid {name}: must be")),
            "{error}"
        );
    }
    let error = telnet(|o| o.upstream.extra_roots_pem = b"none".to_vec()).unwrap_err();
    assert!(error.contains("no certificate found"), "{error}");

    for url in ["", "http://h/", "ws://u:p@h/", "ws://h/#x"] {
        let telnet = TelnetWsGateway::new(url, TelnetGatewayOptions::default());
        assert!(matches!(telnet, Err(GatewayError::Upstream(_))), "{url}");
    }
}

proptest! {
    /// Whatever the upstream asks for, the session stays on its server.
    #[test]
    fn redirects_stay_on_the_origin(path in "[/a-z@:?#\\\\ .%]{0,20}|/\\PC{0,20}") {
        if let Some(url) = apply_redirect(URL, &path) {
            let uri: tokio_tungstenite::tungstenite::http::Uri = url.parse().unwrap();
            prop_assert!(!path.contains(char::is_control));
            prop_assert_eq!(uri.scheme_str(), Some("wss"));
            prop_assert_eq!(uri.authority().unwrap().as_str(), "host.example");
            prop_assert_eq!(uri.path_and_query().unwrap().as_str(), path);
        }
    }

    #[test]
    fn upstream_text_never_panics(messages in prop::collection::vec("\\PC{0,40}|[\u{10}\u{2}0-9a-f:{}\"]{0,40}", 0..6)) {
        let mut decoder = UpstreamDecoder::new(TextEncoding::Cp437);
        for message in messages {
            let _ = decoder.feed(&message);
        }
    }

    #[test]
    fn token_records_round_trip(token in "[!-~]{1,40}", id in any::<Option<i64>>()) {
        let record = json!({"token": token, "player_id": id}).to_string();
        prop_assert_eq!(parse_token_record(&record), ResumeToken::new(&token, id));
    }

    #[test]
    fn slots_are_given_back(ips in prop::collection::vec(0u8..4, 1..60), max in 1usize..5) {
        let limiter = ConnectionLimiter::new(max * 2, max);
        let mut slots = Vec::new();
        for ip in ips {
            let ip = IpAddr::from([10, 0, 0, ip]);
            slots.extend(limiter.admit(ip));
            prop_assert!(limiter.count(ip) <= max);
            prop_assert!(slots.len() <= max * 2);
        }
        drop(slots);
        prop_assert_eq!(limiter.tracked(), 0);
    }
}
