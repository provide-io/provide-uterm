// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! What a tunnel's traffic makes `uterm watch` show: whatever a request or an
//! answer holds, no character of it drives the terminal.

#![no_main]

use libfuzzer_sys::fuzz_target;
use provide_uterm::cli::{parse_http_frames, render, Key, Layout, WatchModel};
use provide_uterm::controlchannel::encode_control_frame;
use serde_json::{json, Map, Value};

fuzz_target!(|input: (&str, &str, &str, &str, (u8, u8), Vec<u8>)| {
    let (raw, method, url, text, size, keys) = input;
    let mut model = WatchModel::new(text, Layout::Horizontal);
    model.resize(u16::from(size.0), u16::from(size.1));
    let request = json!({
        "_channel": "http", "type": "http_req", "id": "1", "method": method, "url": url,
        "headers": {text: url}, "body_b64": text,
    });
    let answer = json!({
        "_channel": "http", "type": "http_res", "id": "1", "status": size.0,
        "status_text": text, "headers": {method: text}, "body_b64": "G1sySg==",
    });
    let frames = [&request, &answer].map(|frame: &Value| {
        let frame: Map<String, Value> = frame.as_object().cloned().unwrap_or_default();
        assert_eq!(
            parse_http_frames(&encode_control_frame(&frame)),
            [frame.clone()]
        );
        frame
    });
    for frame in frames.iter().chain(&parse_http_frames(raw)) {
        model.frame(frame);
    }
    for key in std::iter::once(0).chain(keys) {
        model.key(match key % 6 {
            0 => Key::Layout,
            1 => Key::Filter,
            2 => Key::Up,
            3 => Key::Down,
            4 => Key::Enter,
            _ => Key::Escape,
        });
        let lines = render(&model);
        assert!(lines.len() <= usize::from(size.1));
        for line in lines {
            assert!(!line.chars().any(char::is_control));
        }
    }
});
