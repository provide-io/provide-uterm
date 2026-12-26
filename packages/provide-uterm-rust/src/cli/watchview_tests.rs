// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

use serde_json::{json, Value};

use super::{human_size, render, truncate};
use crate::cli::watchmodel::{Key, Layout, WatchModel};

fn model(layout: Layout, frames: &[Value]) -> WatchModel {
    let mut model = WatchModel::new("tunXYZ", layout);
    model.set_connection(Ok(()));
    for frame in frames {
        model.frame(frame.as_object().expect("object"));
    }
    model
}

fn traffic() -> Vec<Value> {
    vec![
        json!({"type": "http_req", "id": "1", "method": "GET", "url": "/api/health",
               "headers": {"Host": "x"}}),
        json!({"type": "http_req", "id": "2", "method": "POST", "url": "/api/data"}),
        json!({"type": "http_res", "id": "1", "status": 200, "status_text": "OK",
               "duration_ms": 12.0, "body_size": 2048, "headers": {"Content-Type": "text/plain"}}),
    ]
}

#[test]
fn the_view_is_the_reference_view() {
    let want = "\
uterm watch — tunXYZ
  Method  URL                                      Status Dur      Size    
> GET     /api/health                              200    12ms     2.0KB   
  POST    /api/data                                ...    -        -       

GET /api/health
200 OK — 12ms

Request Headers
  Host: x

Response Headers
  Content-Type: text/plain
 tunXYZ  Connected  2 requests  layout=horizontal  filter=ALL  [l]ayout [f]ilter [q]uit";
    let mut model = model(Layout::Horizontal, &traffic());
    model.resize(100, 24);
    assert_eq!(render(&model).join("\n"), want);
}

#[test]
fn the_vertical_layout_has_the_details_beside_the_requests() {
    let mut model = model(Layout::Vertical, &traffic());
    model.resize(120, 10);
    let want = "\
uterm watch — tunXYZ
  Method  URL                       Status Dur      Size     │ GET /api/health
> GET     /api/health               200    12ms     2.0KB    │ 200 OK — 12ms
  POST    /api/data                 ...    -        -        │
                                                             │ Request Headers
                                                             │   Host: x
                                                             │
                                                             │ Response Headers
                                                             │   Content-Type: text/plain
 tunXYZ  Connected  2 requests  layout=vertical  filter=ALL  [l]ayout [f]ilter [q]uit";
    assert_eq!(render(&model).join("\n"), want);
    model.resize(120, 5);
    let small = render(&model);
    assert_eq!(small.len(), 5);
    assert!(small[1].contains("│ GET /api/health"), "{small:?}");
}

#[test]
fn an_empty_view_says_so() {
    let model = WatchModel::new("t", Layout::Horizontal);
    let view = render(&model).join("\n");
    assert!(view.contains("\n  (no requests)\n\n(select a request)\n t  Disconnected  0 requests"));
}

#[test]
fn why_there_is_no_connection_is_told() {
    let mut model = WatchModel::new("t", Layout::Horizontal);
    model.set_connection(Err("refused\u{1b}[2J".to_owned()));
    let view = render(&model).join("\n");
    assert!(view.contains(r"Disconnected (refused\u{1b}[2J)"), "{view}");
}

#[test]
fn leaving_clears_the_view() {
    let mut model = model(Layout::Horizontal, &traffic());
    model.key(Key::Quit);
    assert_eq!(render(&model), [""; 0]);
}

#[test]
fn the_modal_layout_shows_either_requests_or_details() {
    let mut frames = traffic();
    frames[2]["body_b64"] = "bGluZSAxCgkgbGluZSAy".into();
    let mut model = model(Layout::Modal, &frames);
    let closed = render(&model).join("\n");
    assert!(
        closed.contains("> GET") && !closed.contains("Host: x"),
        "{closed}"
    );
    model.key(Key::Enter);
    let open = render(&model).join("\n");
    assert!(!open.contains("> GET") && open.starts_with("GET /api/health\n200 OK — 12ms\n"));
    assert!(
        open.ends_with("\nResponse Body\nline 1\n     line 2"),
        "{open}"
    );
}

#[test]
fn the_selected_request_is_in_sight() {
    let frames: Vec<Value> = (0..100)
        .map(|n| json!({"type": "http_req", "id": n, "method": "GET", "url": format!("/{n}")}))
        .collect();
    for layout in [Layout::Horizontal, Layout::Vertical, Layout::Modal] {
        let mut model = model(layout, &frames);
        for size in [5, 10, 24, 200] {
            model.resize(80, size);
            for _ in 0..100 {
                model.key(Key::Up);
            }
            for _ in 0..70 {
                let lines = render(&model);
                assert!(lines.iter().any(|line| line.starts_with("> ")), "{size}");
                assert!(lines.last().is_some_and(|line| line.starts_with(" tunXYZ")));
                assert!(lines.len() <= usize::from(size));
                model.key(Key::Down);
            }
        }
    }
}

#[test]
fn what_a_request_says_cannot_drive_the_terminal() {
    let hostile = "\u{1b}]0;x\u{7}\r\n\u{9b}2J\u{202e}";
    let model = model(
        Layout::Horizontal,
        &[
            json!({"type": "http_req", "id": "1", "method": hostile, "url": hostile,
                   "headers": {hostile: hostile}, "body_b64": "G1sySgobWzJK"}),
            json!({"type": "http_res", "id": "1", "status": 1, "status_text": hostile}),
        ],
    );
    for line in render(&model) {
        assert!(
            !line.contains(|c: char| c.is_control() || c == '\u{202e}'),
            "{line:?}"
        );
    }
}

#[test]
fn sizes_are_short() {
    for (size, want) in [
        (0, "0B"),
        (512, "512B"),
        (1023, "1023B"),
        (2048, "2.0KB"),
        (3 * 1024 * 1024, "3.0MB"),
    ] {
        assert_eq!(human_size(size), want);
    }
}

#[test]
fn long_text_is_cut_between_characters() {
    for (text, width, want) in [
        ("short", 40, "short"),
        ("abcdef", 4, "abc…"),
        ("ab", 1, "a"),
        ("ab", 0, ""),
        ("", 0, ""),
        ("ééé", 3, "ééé"),
        ("éééé", 3, "éé…"),
    ] {
        assert_eq!(truncate(text, width), want);
    }
}
