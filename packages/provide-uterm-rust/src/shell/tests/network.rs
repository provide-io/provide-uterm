// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! The commands that download, against a loopback server on an ephemeral port.

use std::io::{Read, Write};
use std::net::TcpListener;
use std::thread::{self, JoinHandle};

use super::media::png;
use super::*;

/// Serves one response to one request, which the thread returns.
fn serve(status: &str, body: &[u8]) -> (String, JoinHandle<String>) {
    let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
    let url = format!("http://{}/", listener.local_addr().unwrap());
    let head = format!(
        "HTTP/1.1 {status}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        body.len()
    );
    let response = [head.as_bytes(), body].concat();
    let server = thread::spawn(move || {
        let (mut stream, _) = listener.accept().unwrap();
        let mut request = Vec::new();
        let mut buffer = [0; 4096];
        loop {
            let read = stream.read(&mut buffer).unwrap();
            request.extend(&buffer[..read]);
            let text = String::from_utf8_lossy(&request).to_lowercase();
            let Some((head, body)) = text.split_once("\r\n\r\n") else {
                assert!(read > 0, "request cut short");
                continue;
            };
            let length = head
                .lines()
                .find_map(|line| line.strip_prefix("content-length: "))
                .map_or(0, |length| length.parse().unwrap());
            if body.len() >= length {
                break;
            }
        }
        // The client may hang up once it has read enough.
        let _ = stream.write_all(&response);
        String::from_utf8(request).unwrap()
    });
    (url, server)
}

/// A URL nothing listens at.
fn refused() -> String {
    let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
    format!("http://{}/", listener.local_addr().unwrap())
}

#[tokio::test]
async fn fetch_statuses() {
    let d = CommandDispatcher::default();
    for (status, body, want) in [
        ("200 OK", "a\nb", "\x1b[32mHTTP 200\x1b[0m\r\na\r\nb\r\n"),
        ("404 Not Found", "no", "\x1b[33mHTTP 404\x1b[0m\r\nno\r\n"),
        ("500 Oops", "", "\x1b[31mHTTP 500\x1b[0m\r\n\r\n"),
    ] {
        let (url, server) = serve(status, body.as_bytes());
        assert_eq!(run(&d, &format!("fetch {url}")).await, want);
        let request = server.join().unwrap();
        assert!(request.starts_with("GET / HTTP/1.1\r\n"), "{request}");
        assert!(request.contains(USER_AGENT), "{request}");
    }
}

#[tokio::test]
async fn fetch_sends_method_and_body() {
    let (url, server) = serve("201 Created", b"Created");
    let line = format!("fetch -X post {url} {{\"key\": \"val\"}}");
    let got = run(&CommandDispatcher::default(), &line).await;
    assert!(got.contains("HTTP 201"), "{got}");
    let request = server.join().unwrap();
    assert!(request.starts_with("POST / "), "{request}");
    assert!(request.ends_with("\r\n\r\n{\"key\": \"val\"}"), "{request}");
}

#[tokio::test]
async fn fetch_shows_the_start_of_a_body() {
    let d = CommandDispatcher::default();
    for (length, shown, more) in [(800, 800, ""), (801, 800, " …"), (1 << 20, 800, " …")] {
        let (url, _server) = serve("200 OK", &vec![b'X'; length]);
        let want = format!("\r\n{}{more}\r\n", "X".repeat(shown));
        let got = run(&d, &format!("fetch {url}")).await;
        assert!(got.ends_with(&want), "{length}: {got}");
    }
    let (url, _server) = serve("200 OK", b"\xff\xfe bad");
    assert!(run(&d, &format!("fetch {url}"))
        .await
        .contains("\u{fffd}\u{fffd} bad"));
}

#[tokio::test]
async fn fetch_errors() {
    let d = CommandDispatcher::default();
    let usage = error_msg("usage: fetch [-X METHOD] <url> [body]");
    for line in ["fetch", "fetch -X", "fetch -X POST"] {
        assert_eq!(run(&d, line).await, usage, "{line}");
    }
    assert_eq!(
        run(&d, "fetch -X b@d http://x/").await,
        error_msg("invalid HTTP method")
    );
    // The URL, which may hold a password, is not repeated.
    let refused = refused().replace("http://", "http://user:hunter2@");
    let got = run(&d, &format!("fetch {refused}")).await;
    assert!(
        got.contains("error:") && got.contains("request failed: "),
        "{got}"
    );
    assert!(!got.contains("hunter2"), "{got}");
    let got = run(&d, "fetch -Xfoo http://x/").await;
    assert!(got.contains("invalid request: "), "{got}");
}

#[tokio::test]
async fn media_over_http() {
    let d = CommandDispatcher::default();
    let (url, _server) = serve("200 OK", b"{\"version\":2}\n[0,\"o\",\"hi\"]");
    assert_eq!(
        animation(&d, &format!("cast {url}")).await.frames,
        [CLEAR_SCREEN, "hi"]
    );
    let (url, _server) = serve("200 OK", &png());
    assert!(run(&d, &format!("render {url}")).await.contains('▄'));
    // As urllib does, an error page is not taken for the file.
    let (url, _server) = serve("404 Not Found", &png());
    assert_eq!(
        run(&d, &format!("render {url}")).await,
        error_msg("cannot fetch: HTTP Error 404: Not Found")
    );
    for url in [refused(), "http://%zz/x".to_owned()] {
        for command in ["cast", "render"] {
            let got = run(&d, &format!("{command} {url}")).await;
            assert!(got.contains("cannot fetch: "), "{got}");
        }
    }
}

#[tokio::test]
async fn oversized_download() {
    let (url, _server) = serve("200 OK", &vec![0; MAX_DOWNLOAD_BYTES + 1]);
    assert_eq!(
        run(&CommandDispatcher::default(), &format!("cast {url}")).await,
        error_msg("cannot fetch: larger than 32 MiB")
    );
}
