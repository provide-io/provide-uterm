// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! The demonstration, as the connector of the reference answers it.

use serde_json::json;

use super::super::{build, Notice};
use super::golden::corpus;
use super::*;

/// The demonstration of the corpus.
fn shell(corpus: &Value, settings: &Value) -> Box<dyn Connector> {
    let text = |key: &str| corpus[key].as_str().expect("text");
    let (id, name) = (text("session_id"), text("display_name"));
    build(id, name, "shell", &config(settings)).expect("built")
}

/// What a connector told whoever watches it, as the reference answers it.
type Told = Arc<Mutex<Vec<&'static str>>>;

fn watched(connector: &dyn Connector) -> Told {
    let told = Told::default();
    let telling = Arc::clone(&told);
    connector.add_watch(Box::new(move |notice| {
        lock(&telling).push(match notice {
            Notice::Output(_) | Notice::Text(_) => "output",
            Notice::Repaint => "snapshot",
            Notice::Mode(InputMode::Open) => "open",
            Notice::Mode(InputMode::Hijack) => "hijack",
        });
    }));
    told
}

/// The screen as the frame that the reference makes of it.
fn frame(connector: &dyn Connector) -> Value {
    let mut screen = serde_json::to_value(connector.snapshot()).expect("json");
    let entries = screen.as_object_mut().expect("an object");
    for gone in ["term", "raw_tail", "captured_at"] {
        entries.remove(gone).expect(gone);
    }
    entries.insert("type".to_owned(), "snapshot".into());
    entries.insert("ts".to_owned(), "<ts>".into());
    screen
}

/// The names [`watched`] has for the messages of the reference.
fn names(messages: &Value) -> Vec<&str> {
    let name = |message: &Value| match message["input_mode"].as_str() {
        Some("open") => "open",
        Some("hijack") => "hijack",
        _ => "snapshot",
    };
    messages
        .as_array()
        .expect("messages")
        .iter()
        .map(name)
        .collect()
}

fn last(messages: &Value) -> &Value {
    messages.as_array().and_then(|all| all.last()).expect("one")
}

#[tokio::test]
async fn a_whole_conversation_replays() {
    let corpus = corpus("connectors_golden.json");
    let connector = shell(&corpus, &json!({}));
    connector.start().await.expect("start");
    let told = watched(&*connector);
    let script = corpus["script"].as_array().expect("a script");
    assert_eq!(script.len(), 22);
    for step in script {
        let name = step["name"].as_str().expect("a name");
        let payload = step["payload"].as_str().expect("a payload");
        lock(&told).clear();
        match step["kind"].as_str().expect("a kind") {
            "input" => connector.handle_input(payload).await.expect("input"),
            "control" => connector.handle_control(payload),
            other => panic!("{name}: {other}"),
        }
        assert_eq!(*lock(&told), names(&step["messages"]), "{name}");
        assert_eq!(frame(&*connector), *last(&step["messages"]), "{name}");
        assert_eq!(connector.analysis(), step["analysis"], "{name}");
        assert_eq!(connector.is_connected(), step["connected"], "{name}");
    }
}

#[tokio::test]
async fn it_starts_and_stops_as_in_the_reference() {
    let corpus = corpus("connectors_golden.json");
    let life = &corpus["lifecycle"];
    let connector = shell(&corpus, &json!({}));
    assert_eq!(connector.is_connected(), life["connected_before_start"]);
    assert!(!connector.has_screen());
    connector.start().await.expect("start");
    assert_eq!(connector.is_connected(), life["connected_after_start"]);
    assert!(connector.has_screen());
    assert_eq!(frame(&*connector), life["initial_snapshot"]);
    assert_eq!(connector.analysis(), life["initial_analysis"]);
    assert_eq!(connector.events().is_empty(), life["poll_is_empty"]);

    let told = watched(&*connector);
    // Whoever begins to watch has not seen the screen yet.
    assert_eq!(std::mem::take(&mut *lock(&told)), ["snapshot"]);
    connector.clear();
    assert_eq!(std::mem::take(&mut *lock(&told)), names(&life["cleared"]));
    assert_eq!(frame(&*connector), *last(&life["cleared"]));
    connector.set_mode("hijack").expect("a mode");
    // Whoever sets the mode knows of it, and tells the hub.
    assert_eq!(*lock(&told), ["snapshot"]);
    assert_eq!(frame(&*connector), *last(&life["set_mode_hijack"]));
    let error = connector.set_mode("sideways").expect_err("no such mode");
    assert_eq!(error.to_string(), life["set_mode_invalid"]);

    connector.stop().await.expect("stop");
    assert_eq!(connector.is_connected(), life["connected_after_stop"]);
    assert!(!connector.has_screen());
    let registry = &corpus["registry"];
    assert_eq!(registry["shell_builds"], "ShellSessionConnector");
}

#[test]
fn it_takes_no_program_and_no_size() {
    let corpus = corpus("connectors_golden.json");
    let config = &corpus["config"];
    assert_eq!(config["valid_keys"], json!(["input_mode"]));
    for (settings, mode) in [
        (json!({}), "input_mode_default"),
        (json!({"input_mode": "hijack"}), "input_mode_hijack"),
    ] {
        let wanted = config[mode].as_str().expect("a mode");
        let analysis = shell(&corpus, &settings).analysis();
        assert!(analysis.contains(&format!("\ninput_mode: {wanted}\n")));
    }
    for key in ["command", "args", "cwd", "env", "cols", "rows", "run_as"] {
        let settings = self::config(&json!({ key: "x" }));
        let refused = build("s", "S", "shell", &settings).err().expect(key);
        let wanted = format!("unknown shell connector_config keys: ['{key}']");
        assert_eq!(refused.to_string(), wanted);
    }
}

/// Nothing runs for it: there is no terminal behind it that could end or say
/// anything.
#[tokio::test]
async fn it_leads_to_nothing() {
    let connector = shell(&corpus("connectors_golden.json"), &json!({}));
    connector.start().await.expect("start");
    connector.handle_input("exit\n").await.expect("input");
    connector
        .handle_input("touch x; id\n")
        .await
        .expect("input");
    assert!(connector.session().is_none() && connector.is_connected());
    let screen = connector.snapshot().screen;
    assert!(screen.contains("session: session: received \"touch x; id\""));
}

/// A name may have line breaks of Python's in it.
#[tokio::test]
async fn the_cursor_is_behind_the_last_line() {
    let connector = shell(&corpus("connectors_golden.json"), &json!({}));
    connector.start().await.expect("start");
    connector
        .handle_input("/nick a\u{2028}bc")
        .await
        .expect("input");
    let cursor = connector.snapshot().cursor;
    // Thirteen lines, three of them broken in two.
    assert_eq!((cursor.x, cursor.y), (4, 15));
}
