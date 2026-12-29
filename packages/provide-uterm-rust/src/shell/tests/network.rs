// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! The commands that download, against a loopback server on an ephemeral port.

use std::io::{Read, Write};
use std::net::TcpListener;
use std::thread::{self, JoinHandle};
use std::time::Duration;

use super::media::png;
use super::*;
use crate::shell::download::Downloader;

/// Serves one response to one request, which the thread returns.
pub(super) fn serve(status: &str, body: &[u8]) -> (String, JoinHandle<String>) {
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
        error_msg("invalid method: B@D")
    );
    // The URL, which may hold a password, is not repeated.
    let refused = refused().replace("http://", "http://user:hunter2@");
    let got = run(&d, &format!("fetch {refused}")).await;
    assert!(
        got.contains("error:") && got.contains("request failed: "),
        "{got}"
    );
    assert!(!got.contains("hunter2"), "{got}");
    // No flag, and so a URL.
    let got = run(&d, "fetch -Xfoo http://x/").await;
    assert!(got.contains("unsupported URL scheme"), "{got}");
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
        error_msg("cannot fetch: longer than 32 MiB")
    );
}

/// A URL parser is lenient, and would take part of the path for the host.
#[tokio::test]
async fn urls_without_a_host() {
    let d = CommandDispatcher::default();
    for (url, want) in [
        ("http:/x", "it names no host"),
        ("http:x", "it names no host"),
        ("https:", "it names no host"),
        ("http:///x", "it names no host"),
        ("http://\\x", "it names no host"),
        ("http://", "empty host"),
        ("http://:80/", "empty host"),
        ("http://user@/", "empty host"),
        ("http://x:port/", "invalid port number"),
    ] {
        let got = run(&d, &format!("fetch {url}")).await;
        assert_eq!(got, error_msg(&format!("invalid URL: {want}")), "{url}");
    }
}

/// The limit is on the whole of a request, and not on each part of the answer.
// With a thread of its own, on which the connection ends.
#[tokio::test(flavor = "multi_thread", worker_threads = 1)]
async fn an_answer_that_never_ends_is_given_up_on() {
    let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
    let url = format!("http://{}/", listener.local_addr().unwrap());
    let server = thread::spawn(move || {
        let (mut stream, _) = listener.accept().unwrap();
        // An answer before the question is none.
        stream.read_exact(&mut [0]).unwrap();
        let head = b"HTTP/1.1 200 OK\r\nContent-Length: 4000\r\n\r\n";
        stream.write_all(head).unwrap();
        // Until the client hangs up.
        while stream.write_all(b"x").is_ok() {
            thread::sleep(Duration::from_millis(5));
        }
    });
    let downloader = Downloader::default();
    let limit = Duration::from_millis(150);
    let asked = downloader.request("GET", &url, None, 4000, limit).await;
    assert_eq!(asked.unwrap_err().to_string(), "timed out");
    server.join().unwrap();
}

/// HTTP names no encoding for a header, and a `Location` may have any byte.
#[tokio::test]
async fn a_location_that_is_not_ascii() {
    let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
    let url = format!("http://{}/", listener.local_addr().unwrap());
    let server = thread::spawn(move || {
        let mut asked = Vec::new();
        for response in [
            &b"HTTP/1.1 302 Found\r\nLocation: /\xe9 a%20b\r\n"[..],
            b"HTTP/1.1 200 OK\r\n",
        ] {
            let (mut stream, _) = listener.accept().unwrap();
            let mut buffer = [0; 4096];
            let read = stream.read(&mut buffer).unwrap();
            let request = String::from_utf8_lossy(&buffer[..read]).into_owned();
            asked.push(request.lines().next().unwrap().to_owned());
            let rest = b"Content-Length: 0\r\nConnection: close\r\n\r\n";
            stream.write_all(&[response, rest].concat()).unwrap();
        }
        asked
    });
    run(&CommandDispatcher::default(), &format!("fetch {url}")).await;
    let asked = server.join().unwrap();
    assert_eq!(asked, ["GET / HTTP/1.1", "GET /%E9%20a%20b HTTP/1.1"]);
}
