// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! The `CPython` connectors, driven by the TypeScript port's generators.
//!
//! What the reference overlays on a screen is not drawn here, so screens are
//! not compared; the output, what is sent, and the analysis are.

use serde_json::json;

use super::super::wsurl::WsUrl;
use super::super::{build, remote, OutputEvent};
use super::*;
use crate::screen::decode_cp437;
use crate::transports::{CloseInitiator, TextEncoding, TransportClose, TransportClosedError};

pub(super) fn corpus(name: &str) -> Value {
    let dir = concat!(env!("CARGO_MANIFEST_DIR"), "/../provide-uterm-ts/testdata");
    let text = std::fs::read_to_string(format!("{dir}/{name}")).expect(name);
    serde_json::from_str(&text).expect(name)
}

fn cases<'a>(corpus: &'a Value, section: &str, want: usize) -> &'a [Value] {
    let cases = corpus[section].as_array().expect(section);
    assert_eq!(cases.len(), want, "{section}");
    cases
}

/// Where this port answers otherwise, on purpose, and what it answers.
fn deviation(name: &str) -> Option<&'static str> {
    Some(match name {
        // Only a real `true` turns host key verification off.
        "the host check turned off with a string"
        | "the host check turned off with a table"
        | "the host check turned off with a one" => {
            "ssh_connector requires known_hosts for session 'sess-1' connecting to 127.0.0.1; \
             set connector_config.known_hosts to a known_hosts file path, \
             or set insecure_no_host_check=true to disable host key verification"
        }
        // File paths, in effect: the reference's asyncssh opens them.
        "several keys named"
        | "one key named as a list"
        | "a list of keys with a hole in it"
        | "no keys at all" => "unknown ssh connector_config keys: ['client_keys']",
        // A viewer is not shown what the URL keeps secret.
        "an endpoint with a port and a query" => "url: wss://feed.example:8443/s?[REDACTED]",
        "an endpoint carrying credentials" => "url: wss://feed.example/s",
        _ => return None,
    })
}

#[test]
fn configurations_are_taken_as_the_reference_takes_them() {
    let mut deviations = 0;
    for (kind, file, count) in [
        ("telnet", "telnetconnector_golden.json", 14),
        ("ssh", "sshconnector_golden.json", 31),
        ("websocket", "wsconnector_golden.json", 18),
    ] {
        for case in cases(&corpus(file), "config_cases", count) {
            let name = case["name"].as_str().expect("a name");
            let got = match build("sess-1", "Demo Session", kind, &config(&case["config"])) {
                Ok(connector) => connector.analysis(),
                Err(error) => error.to_string(),
            };
            if let Some(want) = deviation(name) {
                deviations += 1;
                assert!(got.contains(want), "{name}: {got}");
                continue;
            }
            let want = if case["error"].is_null() {
                &case["analysis"]
            } else {
                &case["error"]
            };
            assert_eq!(&got, want, "{kind}: {name}");
        }
    }
    assert_eq!(deviations, 9);
}

#[test]
fn names_nobody_defined_are_refused_alike() {
    let corpus = corpus("connectors_golden.json");
    let refusal = |kind: &str, value: &Value| match build("w1", "n", kind, &config(value)) {
        Ok(_) => panic!("{kind} was built"),
        Err(error) => error.to_string(),
    };
    assert_eq!(
        refusal("carrier-pigeon", &json!({})),
        corpus["registry"]["unknown_type"]
    );
    if cfg!(unix) {
        let config = &corpus["config"];
        assert_eq!(
            refusal("shell", &json!({"zeta": 1, "alpha": 2})),
            config["several_unknown_keys"]
        );
        assert_eq!(
            refusal("shell", &json!({"host": "h"})),
            config["unknown_key"]
        );
    }
}

#[test]
fn urls_are_divided_alike() {
    let corpus = corpus("wsconnector_golden.json");
    let urls = corpus["parsed_urls"].as_object().expect("urls");
    assert_eq!(urls.len(), 11);
    for (text, want) in urls {
        let dialed = want["scheme"] == "ws" || want["scheme"] == "wss";
        match WsUrl::parse(text) {
            Ok(url) => assert_eq!(url.host, want["host"], "{text}"),
            Err(error) => assert!(!dialed || want["host"] == "", "{text}: {error}"),
        }
    }
}

/// The corpus's `messages` that carry output, as text.
fn output(case: &Value) -> String {
    let messages = case["messages"].as_array().expect("messages").iter();
    messages
        .filter(|message| message["type"] == "term")
        .map(|message| message["data"].as_str().expect("text"))
        .collect()
}

fn decoded(events: &[OutputEvent]) -> String {
    events
        .iter()
        .map(|event| decode_cp437(&event.data))
        .collect()
}

/// The generators name each script's steps; the corpora hold the outcomes.
async fn act(connector: &dyn Connector, name: &str) {
    let input = |text: &'static str| connector.handle_input(text);
    match name {
        "input sent upstream" if connector.analysis().contains("\nuser: ") => {
            input("ls -la\r\n").await.expect("input");
        }
        "input sent upstream" => input("list\r\n").await.expect("input"),
        "input outside ASCII sent upstream" if connector.analysis().contains("\nuser: ") => {
            input("echo naïve\r\n").await.expect("input");
        }
        "input the endpoint cannot spell" | "input outside ASCII sent upstream" => {
            input("naïve\r\n").await.expect("input");
        }
        "control taken and held" => connector.handle_control("pause"),
        "control taken and released" => {
            connector.handle_control("pause");
            connector.handle_control("resume");
        }
        "a step requested" => connector.handle_control("step"),
        "a control action nobody defined" => connector.handle_control("rewind"),
        "the mode changed to hijack" => connector.set_mode("hijack").expect("a mode"),
        "the mode changed back" => connector.set_mode("open").expect("a mode"),
        "the screen cleared" => connector.clear(),
        _ => {}
    }
}

/// A chunk of the corpus as the transport would hand it over.
fn received(chunk: &Value) -> Result<Vec<u8>, TransportError> {
    if chunk.get("closed").is_some() {
        let close = TransportClose::new(CloseInitiator::Remote);
        return Err(TransportClosedError::new("closed", close).into());
    }
    // Bytes were written one character each; text is sent so.
    let text = chunk.as_str().or_else(|| chunk["data"].as_str());
    Ok(TextEncoding::Latin1.encode(text.expect("data")))
}

async fn replay(connector: TransportConnector, encoding: SendEncoding, case: &Value, chunks: &str) {
    let name = case["name"].as_str().expect("a name");
    let fake = Arc::new(Fake::default());
    let dialed = Arc::clone(&fake);
    let build = move || session_with(Arc::clone(&dialed), target(false), encoding);
    let connector = connector.with_build(Box::new(build));
    connector.start().await.expect("start");
    for chunk in case[chunks].as_array().expect("chunks") {
        fake.queue(received(chunk));
    }
    let want = output(case);
    let connected = case["connected"].as_bool().expect("a bool");
    eventually(name, || {
        decoded(&connector.events()) == want && connector.is_connected() == connected
    })
    .await;
    act(&connector, name).await;
    assert_eq!(connector.analysis(), case["analysis"], "{name}");
    // Bytes were written one character each here too, but for what the
    // reference's WebSocket sends as text.
    let sent: Vec<String> = lock(&fake.sent)
        .iter()
        .map(|data| match chunks {
            "frames" => String::from_utf8(data.clone()).expect("text"),
            _ => data.iter().map(|&b| char::from(b)).collect(),
        })
        .collect();
    assert_eq!(json!(sent), case["sent"], "{name}");
    if name == "the screen cleared" {
        assert!(connector.events().is_empty());
        assert_eq!(connector.snapshot().screen.trim(), "");
    }
}

#[tokio::test]
async fn telnet_sessions_replay() {
    let corpus = corpus("telnetconnector_golden.json");
    for case in cases(&corpus, "drive_cases", 19) {
        let connector = remote::telnet("sess-1", &config(&case["config"])).expect("built");
        replay(connector, SendEncoding::Cp437, case, "chunks").await;
    }
    refuses_a_mode(&corpus, &remote::telnet("s", &Map::new()).expect("built"));
}

#[tokio::test]
async fn ssh_sessions_replay() {
    let corpus = corpus("sshconnector_golden.json");
    for case in cases(&corpus, "drive_cases", 23) {
        let mut config = config(&case["config"]);
        config.insert("insecure_no_host_check".into(), true.into());
        let connector = remote::ssh("sess-1", &config).expect("built");
        replay(connector, SendEncoding::Utf8, case, "chunks").await;
    }
}

#[tokio::test]
async fn websocket_sessions_replay() {
    let corpus = corpus("wsconnector_golden.json");
    let mut skipped = 0;
    for case in cases(&corpus, "drive_cases", 23) {
        // The reference shows text frames as they are; here, as in Go, every
        // frame is terminal bytes, and these are drawn as CP437.
        if case["name"] == "a text frame with characters outside ASCII" {
            skipped += 1;
            continue;
        }
        let mut config = config(&case["config"]);
        config.insert("url".into(), corpus["url"].clone());
        let connector = remote::websocket("sess-1", &config).expect("built");
        replay(connector, SendEncoding::Utf8, case, "frames").await;
    }
    assert_eq!(skipped, 1);
}

fn refuses_a_mode(corpus: &Value, connector: &dyn Connector) {
    let error = connector.set_mode("readonly").expect_err("no such mode");
    assert_eq!(error.to_string(), corpus["mode_refusal"]["error"]);
}
