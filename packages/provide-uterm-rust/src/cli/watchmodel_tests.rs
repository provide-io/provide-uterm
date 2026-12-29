// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

use proptest::prelude::*;
use serde_json::{json, Map, Value};

use super::{parse_http_frames, Key, Layout, WatchModel, MAX_EXCHANGES, MAX_RETAINED_BYTES};
use crate::controlchannel::{encode_control_frame, encode_terminal_data};

fn map(value: Value) -> Map<String, Value> {
    match value {
        Value::Object(map) => map,
        other => panic!("not an object: {other}"),
    }
}

fn request(id: &str, method: &str) -> Map<String, Value> {
    map(json!({"_channel": "http", "type": "http_req", "id": id, "method": method, "url": "/"}))
}

fn model(requests: &[(&str, &str)]) -> WatchModel {
    let mut model = WatchModel::new("t", Layout::Horizontal);
    for (id, method) in requests {
        model.frame(&request(id, method));
    }
    model
}

#[test]
fn only_whole_frames_of_the_http_channel_are_taken() {
    let wanted = request("1", "GET");
    let frame = encode_control_frame(&wanted);
    let other = encode_control_frame(&map(json!({"_channel": "term", "type": "snapshot"})));
    let text = format!(
        "noise{frame}gap{other}{}{frame}",
        encode_terminal_data("\u{10}")
    );
    assert_eq!(parse_http_frames(&text), [wanted.clone(), wanted.clone()]);
    for broken in [
        "\u{10}\u{2}zzzzzzzz:{}",
        "\u{10}\u{2}+0000002:{}",
        "\u{10}\u{2}00000002X{}",
        "\u{10}\u{2}00000002",
        "\u{10}\u{2}ffffffff:{}",
        "\u{10}\u{2}00000001:é",
        "\u{10}\u{2}00000002:[]",
        "\u{10}\u{2}00000002:nope",
        "\u{10}",
        "",
    ] {
        assert!(parse_http_frames(broken).is_empty(), "{broken:?}");
    }
    // What follows a header that is not one is still looked at.
    let text = format!("\u{10}\u{2}zz{frame}");
    assert_eq!(parse_http_frames(&text), [wanted]);
}

#[test]
fn a_frame_that_is_not_ascii_does_not_hide_the_next() {
    let mut first = request("1", "GET");
    first.insert("url".to_owned(), "/→/ü".into());
    let second = request("2", "GET");
    let text = encode_control_frame(&first) + &encode_control_frame(&second);
    assert_eq!(parse_http_frames(&text), [first, second]);
}

#[test]
fn an_answer_finds_its_request() {
    let mut model = model(&[("a", "GET"), ("b", "GET"), ("a", "PUT")]);
    model.frame(&map(json!({
        "type": "http_res", "id": "a", "status": 204.0, "status_text": "No Content",
        "duration_ms": 1.5, "body_size": "x", "headers": {"B": "1", "A": "2", "C": 3},
    })));
    model.frame(&map(
        json!({"type": "http_res", "id": "none", "status": 500}),
    ));
    model.frame(&map(json!({"type": "other"})));
    model.frame(&Map::new());
    let answers: Vec<_> = model.exchanges().map(|e| e.answer.clone()).collect();
    assert_eq!((answers.len(), &answers[0], &answers[1]), (3, &None, &None));
    let answer = answers[2].as_ref().expect("the latest of that ID");
    assert_eq!(
        (answer.status, answer.status_text.as_str()),
        (204, "No Content")
    );
    assert!((answer.duration_ms - 1.5).abs() < f64::EPSILON);
    let headers = [("B", "1"), ("A", "2")].map(|(k, v)| (k.to_owned(), v.to_owned()));
    assert_eq!(answer.content.headers, headers);
    assert_eq!(answer.content.body_size, 0);
}

#[test]
fn numbers_are_read_whatever_they_are() {
    let mut model = model(&[("1", "GET")]);
    for (status, want) in [
        ("200", 200),
        ("200.9", 200),
        ("1e999", 0),
        ("-3", -3),
        ("1e30", i64::MAX),
        ("\"200\"", 0),
        ("null", 0),
    ] {
        let text = format!(r#"{{"type":"http_res","id":1,"status":{status}}}"#);
        model.frame(&map(serde_json::from_str(&text).expect("json")));
        let answer = model.exchanges().next().and_then(|e| e.answer.clone());
        assert_eq!(answer.expect("answer").status, want, "{status}");
    }
}

#[test]
fn keys_change_the_layout_the_filter_and_the_selection() {
    let mut model = model(&[("1", "GET"), ("2", "POST"), ("3", "GET")]);
    let selected = |model: &WatchModel| model.selected().map(|e| e.id.clone());
    assert_eq!(selected(&model).as_deref(), Some("1"));
    for want in ["vertical", "modal", "horizontal"] {
        model.key(Key::Layout);
        assert_eq!(model.layout.name(), want);
    }
    model.key(Key::Up);
    for _ in 0..5 {
        model.key(Key::Down);
    }
    assert_eq!(selected(&model).as_deref(), Some("3"));
    model.key(Key::Filter);
    // The cursor was past the two that are left.
    assert_eq!(
        (model.filter, selected(&model).as_deref()),
        ("GET", Some("1"))
    );
    model.key(Key::Down);
    assert_eq!(selected(&model).as_deref(), Some("3"));
    model.key(Key::Up);
    let mut seen = vec![model.filter];
    for _ in 0..7 {
        model.key(Key::Filter);
        seen.push(model.filter);
    }
    let methods = [
        "GET", "POST", "PUT", "DELETE", "PATCH", "HEAD", "OPTIONS", "",
    ];
    assert_eq!(seen, methods);
    assert!(!model.quitting());
    model.key(Key::Quit);
    assert!(model.quitting());
}

#[test]
fn details_open_in_the_modal_layout_only() {
    let mut model = model(&[("1", "GET")]);
    model.key(Key::Enter);
    assert!(!model.show_detail);
    model.key(Key::Layout);
    model.key(Key::Layout);
    model.key(Key::Enter);
    assert!(model.show_detail);
    model.key(Key::Escape);
    assert!(!model.show_detail);
}

#[test]
fn a_body_is_shown_or_what_is_known_of_it() {
    for (frame, want) in [
        (json!({"body_b64": "aGk=", "body_size": 2}), "hi"),
        (json!({"body_b64": "/w=="}), "\u{fffd}"),
        (json!({"body_b64": "!!!notb64"}), "(decode error)"),
        (
            json!({"body_truncated": true, "body_size": 2048}),
            "(truncated, 2.0KB)",
        ),
        (
            json!({"body_binary": true, "body_size": 1024.0}),
            "(binary, 1.0KB)",
        ),
        (json!({}), ""),
    ] {
        assert_eq!(super::Content::parse(&map(frame)).body(), want);
    }
}

#[test]
fn the_oldest_exchanges_are_forgotten() {
    let mut model = model(&[]);
    for n in 0..MAX_EXCHANGES {
        model.frame(&request(&n.to_string(), "GET"));
    }
    model.key(Key::Down);
    model.frame(&request("new", "GET"));
    assert_eq!(model.exchanges().count(), MAX_EXCHANGES);
    assert_eq!(model.requests, MAX_EXCHANGES + 1);
    // The cursor is on the same exchange still.
    assert_eq!(model.selected().map(|e| e.id.as_str()), Some("1"));

    let mut large = request("large", "GET");
    large.insert(
        "body_b64".to_owned(),
        "a".repeat(MAX_RETAINED_BYTES / 2).into(),
    );
    for _ in 0..3 {
        model.frame(&large);
    }
    assert!(model.exchanges().count() <= 2);
    assert!(model.retained <= MAX_RETAINED_BYTES);
}

fn keys() -> impl Strategy<Value = Key> {
    prop_oneof![
        Just(Key::Layout),
        Just(Key::Filter),
        Just(Key::Up),
        Just(Key::Down),
        Just(Key::Enter),
        Just(Key::Escape),
    ]
}

fn frames() -> impl Strategy<Value = Map<String, Value>> {
    let text = prop_oneof!["[ab]", "GET|POST|DELETE", ".{0,8}"];
    (
        "http_req|http_res|x",
        text.clone(),
        text.clone(),
        text,
        any::<f64>(),
    )
        .prop_map(|(kind, id, method, body, number)| {
            map(json!({
                "type": kind, "id": id, "method": method, "url": method, "status": number,
                "duration_ms": number, "body_size": number, "body_b64": body,
                "headers": {method.clone(): body},
            }))
        })
}

proptest! {
    #[test]
    fn the_cursor_is_on_an_exchange_if_there_is_one(
        steps in proptest::collection::vec(prop_oneof![
            keys().prop_map(Ok), frames().prop_map(Err)
        ], 0..60),
        size in any::<(u16, u16)>(),
    ) {
        let mut model = WatchModel::new("t", Layout::Horizontal);
        model.resize(size.0 % 200, size.1 % 60);
        for step in steps {
            match step {
                Ok(key) => model.key(key),
                Err(frame) => model.frame(&frame),
            }
            prop_assert_eq!(model.selected().is_some(), model.filtered().next().is_some());
            let kept: usize = model.exchanges().map(super::Exchange::bytes).sum();
            prop_assert_eq!(kept, model.retained);
            let lines = super::super::watchview::render(&model);
            prop_assert!(lines.len() <= usize::from(size.1 % 60));
            for line in lines {
                prop_assert!(line.chars().count() <= usize::from(size.0 % 200));
                prop_assert!(!line.chars().any(char::is_control), "{:?}", line);
            }
        }
    }

    #[test]
    fn any_text_is_searched_for_frames(text in "[\u{10}\u{2}0-9a-f:{}é\"]{0,60}") {
        let _ = parse_http_frames(&text);
    }

    #[test]
    fn frames_are_found_among_any_output(
        output in proptest::collection::vec(any::<String>(), 1..5),
        url in any::<String>(),
    ) {
        let mut frame = request("1", "GET");
        frame.insert("url".to_owned(), url.into());
        let encoded = encode_control_frame(&frame);
        let text: String = output.iter().map(|o| encode_terminal_data(o) + &encoded).collect();
        prop_assert_eq!(parse_http_frames(&text), vec![frame; output.len()]);
    }
}
