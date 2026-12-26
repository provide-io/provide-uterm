// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Replays the reference's corpus of `fetch`, `render` and `cast`: the lines
//! typed, what a web server is asked for each, and what the shell writes.

use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::Arc;
use std::thread;

use base64::prelude::{Engine as _, BASE64_STANDARD};
use serde_json::{json, Map, Value};

use super::*;
use crate::render::{
    MAX_IMAGE_FRAMES, MAX_IMAGE_OUTPUT_CHARS, MAX_IMAGE_PIXELS, MAX_RENDER_COLS, MAX_RENDER_ROWS,
};
use crate::shell::download::MAX_REDIRECTS;

const GOLDEN: &str = concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../provide-uterm-ts/testdata/shellcommands_golden.json"
);

#[derive(Default)]
struct Web {
    pages: Mutex<Map<String, Value>>,
    asked: Mutex<Vec<Value>>,
}

impl Web {
    /// Serves the pages on a free port for as long as the tests run.
    fn serve(self: &Arc<Self>) -> String {
        let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let (web, own) = (Arc::clone(self), base.clone());
        thread::spawn(move || {
            for stream in listener.incoming() {
                web.answer(stream.unwrap(), &own);
            }
        });
        base
    }

    fn answer(&self, mut stream: TcpStream, base: &str) {
        let mut reader = BufReader::new(stream.try_clone().unwrap());
        let mut first = String::new();
        reader.read_line(&mut first).unwrap();
        let mut length = 0;
        loop {
            let mut header = String::new();
            reader.read_line(&mut header).unwrap();
            let Some((name, value)) = header.split_once(':') else {
                break;
            };
            if name.eq_ignore_ascii_case("content-length") {
                length = value.trim().parse().unwrap();
            }
        }
        let mut sent = vec![0; length];
        reader.read_exact(&mut sent).unwrap();
        let (method, path) = first.split_once(' ').unwrap();
        let (path, _) = path.split_once(' ').unwrap();
        let sent = String::from_utf8(sent).unwrap();
        let asked = json!({"method": method, "path": path, "body": sent});
        self.asked.lock().unwrap().push(asked);

        let page = self.pages.lock().unwrap().get(path).cloned();
        let missing = json!({"status": 404, "body_base64": "bm90aGluZyBoZXJl"});
        let page = page.unwrap_or(missing);
        let body = page["body_base64"].as_str().unwrap();
        let body = BASE64_STANDARD.decode(body).unwrap();
        let location = page["location"].as_str().map_or_else(String::new, |to| {
            format!("Location: {}\r\n", to.replace("{base}", base))
        });
        let head = format!(
            "HTTP/1.1 {} Whatever\r\n{location}Content-Length: {}\r\nConnection: close\r\n\r\n",
            page["status"],
            body.len()
        );
        // The client may hang up once it has read enough.
        let _ = stream.write_all(&[head.as_bytes(), &body].concat());
    }
}

fn golden() -> Value {
    serde_json::from_str(&std::fs::read_to_string(GOLDEN).unwrap()).unwrap()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 1)]
async fn lines_do_as_in_the_reference() {
    let golden = golden();
    let web = Arc::new(Web::default());
    let base = web.serve();
    let dispatcher = CommandDispatcher::default();
    for (section, count) in [
        ("urls", 27),
        ("fetch", 28),
        ("flags", 45),
        ("cast", 25),
        ("unknown", 2),
        ("render", 26),
    ] {
        let rows = golden[section].as_array().unwrap();
        assert_eq!(rows.len(), count, "{section}");
        for row in rows {
            *web.pages.lock().unwrap() = row["pages"].as_object().unwrap().clone();
            web.asked.lock().unwrap().clear();
            let line = row["line"].as_str().unwrap().replace("{base}", &base);
            let (output, animation) = match dispatcher.dispatch(&line).await {
                CommandOutput::Text(text) => (json!(text.concat()), Value::Null),
                CommandOutput::Animated(AnimatedResult {
                    frames,
                    fps,
                    looped,
                }) => (
                    Value::Null,
                    json!({"frames": frames, "fps": fps, "loop": looped}),
                ),
            };
            let asked = Value::from(web.asked.lock().unwrap().clone());
            let got = json!({"output": output, "animation": animation, "asked": asked});
            let want = json!({
                "output": row["output"], "animation": row["animation"], "asked": row["asked"],
            });
            assert_eq!(got, want, "{section}: {}", row["name"]);
        }
    }
}

#[test]
fn limits() {
    let limits = json!({
        "download_bytes": MAX_DOWNLOAD_BYTES,
        "redirects": MAX_REDIRECTS,
        "fetch_timeout_s": FETCH_TIMEOUT.as_secs_f64(),
        "media_timeout_s": MEDIA_TIMEOUT.as_secs_f64(),
        "fps": MAX_FPS,
        "cols": MAX_RENDER_COLS,
        "rows": MAX_RENDER_ROWS,
        "recording_frames": MAX_CAST_FRAMES,
        "animation_frames": MAX_IMAGE_FRAMES,
        "animation_pixels": MAX_IMAGE_PIXELS,
        "animation_output_chars": MAX_IMAGE_OUTPUT_CHARS,
    });
    assert_eq!(limits, golden()["limits"]);
}
