// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! The `CPython` connectors, driven by the TypeScript port's generators.
//!
//! What the reference overlays on a screen is not drawn here, so screens are
//! not compared; the output, what is sent, and the analysis are.

use futures_util::{SinkExt as _, StreamExt as _};
use serde_json::json;
use tokio::net::TcpListener;
use tokio::sync::mpsc::{unbounded_channel, UnboundedReceiver};
use tokio_tungstenite::tungstenite::Message;

use super::super::config::Config;
use super::super::wsurl::WsUrl;
use super::super::{build, remote, Notice};
use super::*;
use crate::transports::TextEncoding;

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

#[test]
fn configurations_are_taken_as_the_reference_takes_them() {
    for (kind, file, count) in [
        ("telnet", "telnetconnector_golden.json", 14),
        ("ssh", "sshconnector_golden.json", 44),
        ("websocket", "wsconnector_golden.json", 21),
    ] {
        for case in cases(&corpus(file), "config_cases", count) {
            let name = case["name"].as_str().expect("a name");
            let got = match build("sess-1", "Demo Session", kind, &config(&case["config"])) {
                Ok(connector) => connector.analysis(),
                Err(error) => error.to_string(),
            };
            let want = if case["error"].is_null() {
                &case["analysis"]
            } else {
                &case["error"]
            };
            assert_eq!(&got, want, "{kind}: {name}");
        }
    }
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

#[test]
fn urls_are_divided_alike() {
    let corpus = corpus("wsconnector_golden.json");
    let urls = corpus["parsed_urls"].as_object().expect("urls");
    assert_eq!(urls.len(), 14);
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

fn watch_output(connector: &dyn Connector) -> Arc<Mutex<String>> {
    let said = Arc::new(Mutex::new(String::new()));
    let output = Arc::clone(&said);
    connector.add_watch(Box::new(move |notice| {
        if let Notice::Text(text) = notice {
            lock(&output).push_str(text);
        }
    }));
    said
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
        "CP437 input" => input("é界🙂").await.expect("input"),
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

/// [`received`] from an SSH channel, where nothing at all is its end.
fn received_by_ssh(chunk: &Value) -> Result<Vec<u8>, TransportError> {
    if chunk["binary"] == false && chunk["data"] != "" {
        return Ok(chunk["data"].as_str().expect("text").as_bytes().to_vec());
    }
    let ended = json!({"closed": true});
    received(if chunk["data"] == "" { &ended } else { chunk })
}

async fn replay(connector: TransportConnector, ssh: bool, case: &Value) {
    let name = case["name"].as_str().expect("a name");
    let fake = Arc::new(Fake::default());
    let dialed = Arc::clone(&fake);
    let (send, receive) = if ssh {
        remote::ssh_encoding(case["config"].get("encoding")).expect("encoding")
    } else {
        (SendEncoding::Cp437, Encoding::Cp437)
    };
    let build = move || session_with(Arc::clone(&dialed), target(false), send, receive);
    let connector = connector.with_build(Box::new(build));
    connector.start().await.expect("start");
    let said = watch_output(&connector);
    for chunk in case["chunks"].as_array().expect("chunks") {
        fake.queue(if ssh {
            received_by_ssh(chunk)
        } else {
            received(chunk)
        });
    }
    let want = output(case);
    let connected = case["connected"].as_bool().expect("a bool");
    eventually(name, || {
        *lock(&said) == want && connector.is_connected() == connected
    })
    .await;
    if name == "incomplete UTF-8 at EOF" {
        shows(&connector, "�").await;
        assert_eq!(
            connector
                .events()
                .iter()
                .flat_map(|e| e.data.iter().copied())
                .collect::<Vec<_>>(),
            [0xf0, 0x9f]
        );
    }
    act(&connector, name).await;
    assert_eq!(connector.analysis(), case["analysis"], "{name}");
    // Bytes were written one character each here too.
    let sent: Vec<String> = lock(&fake.sent)
        .iter()
        .map(|data| data.iter().map(|&b| char::from(b)).collect())
        .collect();
    assert_eq!(json!(sent), case["sent"], "{name}");
    was_cleared(&connector, name);
}

fn was_cleared(connector: &dyn Connector, name: &str) {
    if name == "the screen cleared" {
        assert_eq!(connector.events().len(), 0);
        assert_eq!(connector.snapshot().screen.trim(), "");
    }
}

#[tokio::test]
async fn telnet_sessions_replay() {
    let corpus = corpus("telnetconnector_golden.json");
    for case in cases(&corpus, "drive_cases", 20) {
        let connector = remote::telnet("sess-1", &config(&case["config"])).expect("built");
        replay(connector, false, case).await;
    }
    refuses_a_mode(&corpus, &remote::telnet("s", &Map::new()).expect("built"));
}

#[tokio::test]
async fn ssh_sessions_replay() {
    let corpus = corpus("sshconnector_golden.json");
    for case in cases(&corpus, "drive_cases", 26) {
        let mut config = config(&case["config"]);
        config.insert("insecure_no_host_check".into(), true.into());
        let connector = remote::ssh("sess-1", &config).expect("built");
        replay(connector, true, case).await;
    }
}

/// An upstream that says what `frames` hold, closing where they do, and tells
/// what it was sent.
async fn upstream(frames: Vec<Value>) -> (String, UnboundedReceiver<String>) {
    let listener = TcpListener::bind(("127.0.0.1", 0)).await.expect("bind");
    let address = listener.local_addr().expect("an address");
    let (tell, told) = unbounded_channel();
    tokio::spawn(async move {
        let (stream, _) = listener.accept().await.expect("a connection");
        let mut peer = tokio_tungstenite::accept_async(stream).await.expect("open");
        for frame in frames {
            if frame.get("closed").is_some() {
                peer.close(None).await.expect("close");
                continue;
            }
            let message = if frame["binary"] == true {
                // Bytes were written one character each.
                Message::binary(received(&frame).expect("bytes"))
            } else {
                Message::text(frame["data"].as_str().expect("text"))
            };
            peer.send(message).await.expect("send");
        }
        while let Some(Ok(message)) = peer.next().await {
            if let Message::Text(text) = message {
                let _ = tell.send(text.to_string());
            }
        }
    });
    (format!("ws://{address}/session"), told)
}

#[tokio::test]
async fn websocket_sessions_replay() {
    let corpus = corpus("wsconnector_golden.json");
    for case in cases(&corpus, "drive_cases", 23) {
        let name = case["name"].as_str().expect("a name");
        let config = config(&case["config"]);
        let keys: Vec<&str> = config.keys().map(String::as_str).collect();
        let config = Config::new("websocket", &config, &keys).expect("known keys");
        let frames = case["frames"].as_array().expect("frames").clone();
        let (dial, mut told) = upstream(frames).await;
        // Shown as the corpus's upstream, but dialed at this one.
        let mut url = WsUrl::parse(corpus["url"].as_str().expect("a url")).expect("a url");
        url.host = "127.0.0.1".to_owned();
        url.dial = dial;
        let connector = remote::websocket_to("sess-1", &config, url).expect("built");
        connector.start().await.expect("start");
        let want = output(case);
        let connected = case["connected"].as_bool().expect("a bool");
        eventually(name, || {
            let events = connector.events().into_iter();
            let text: Vec<u8> = events.flat_map(|event| event.data).collect();
            text == want.as_bytes() && connector.is_connected() == connected
        })
        .await;
        act(&connector, name).await;
        assert_eq!(connector.analysis(), case["analysis"], "{name}");
        was_cleared(&connector, name);
        if name == "a text frame with characters outside ASCII" {
            shows(&connector, "h\u{e9}llo \u{2603}").await;
        }
        connector.stop().await.expect("stop");
        let mut sent = Vec::new();
        while let Some(text) = told.recv().await {
            sent.push(text);
        }
        assert_eq!(json!(sent), case["sent"], "{name}");
    }
}

/// Reading goes on by itself here, so what was left is read as it always is.
#[tokio::test]
async fn failed_writes_replay() {
    let url = json!({"url": "wss://feed.example/session"});
    let unchecked = json!({"insecure_no_host_check": true});
    for kind in ["telnet", "ssh", "ws"] {
        let (built, encoding): (fn(&_, &_) -> _, _) = match kind {
            "telnet" => (remote::telnet, Encoding::Cp437),
            "ssh" => (remote::ssh, Encoding::Utf8),
            _ => (remote::websocket, Encoding::Utf8),
        };
        let config = match kind {
            "telnet" => Map::new(),
            "ssh" => config(&unchecked),
            _ => config(&url),
        };
        let corpus = corpus(&format!("{kind}connector_golden.json"));
        for case in cases(&corpus, "failed_writes", 3) {
            let name = format!("{kind}: {}", case["name"]);
            let fake = Arc::new(Fake::default());
            let dialed = Arc::clone(&fake);
            let connector = built("sess-1", &config).expect(kind);
            let connector = connector.with_build(Box::new(move || {
                let dialed = Arc::clone(&dialed);
                session_with(dialed, target(false), SendEncoding::Utf8, encoding)
            }));
            connector.start().await.expect("start");
            let said = watch_output(&connector);
            fake.is_gone.store(true, Ordering::SeqCst);
            connector.handle_input("x").await.expect(&name);
            for left in case["left"].as_array().expect("left") {
                let data = left.as_str().expect("text");
                fake.queue(if kind == "ws" {
                    Ok(data.as_bytes().to_vec())
                } else {
                    received(left)
                });
            }
            fake.queue(received(&json!({"closed": true})));
            eventually(&name, || !connector.is_connected()).await;
            assert_eq!(connector.is_connected(), case["connected"], "{name}");
            let want = output(case);
            assert_eq!(*lock(&said), want, "{name}");
            assert_eq!(connector.analysis(), case["analysis"], "{name}");
            for line in want.lines() {
                shows(&connector, line).await;
            }
            connector.handle_input("y").await.expect(&name);
            assert_eq!(connector.analysis(), case["analysis"], "{name}");
        }
    }
}

/// Python's `websockets` refuses such a URL, but only as it is dialed.
#[tokio::test]
async fn a_url_with_half_a_login_is_not_dialed() {
    let value = config(&json!({"url": "ws://token@127.0.0.1:1/"}));
    let connector = remote::websocket("sess-1", &value).expect("built");
    let error = connector.start().await.expect_err("no password");
    let error = error.to_string();
    assert!(error.contains("without a password"), "{error}");
    assert!(!error.contains("token"), "{error}");
}

fn refuses_a_mode(corpus: &Value, connector: &dyn Connector) {
    let error = connector.set_mode("readonly").expect_err("no such mode");
    assert_eq!(error.to_string(), corpus["mode_refusal"]["error"]);
}
