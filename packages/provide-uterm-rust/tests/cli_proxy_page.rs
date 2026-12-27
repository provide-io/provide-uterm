// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! The browser terminal `uterm proxy` serves beside its WebSocket (reference:
//! `cli/__init__.py`, `_cmd_proxy`).

// Reason: a test asserts by panicking, in its helpers as in its test functions.
#![allow(clippy::expect_used, clippy::panic)]

mod cli_support;
mod tunnelclient_support;

use std::path::Path;

use cli_support::{start, uterm, Running};
use tempfile::TempDir;
use tunnelclient_support::*;

const MANIFEST: &str = r#"{
    "terminal.html": {"file": "assets/page.js", "css": ["assets/page-A.css", "assets/page-B.css"]},
    "src/terminal.ts": {"file": "assets/terminal_script-A.js"}
}"#;

/// A frontend directory with these files.
fn frontend(files: &[(&str, &str)]) -> TempDir {
    let root = TempDir::new().expect("a directory");
    for (name, text) in files {
        let path = root.path().join(name);
        std::fs::create_dir_all(path.parent().expect("a parent")).expect("made");
        std::fs::write(path, text).expect("written");
    }
    root
}

fn args<'a>(remote: &'a str, frontend: &'a str, more: &[&'a str]) -> Vec<&'a str> {
    let mut args = vec!["proxy", "127.0.0.1", remote, "--port", "0"];
    args.extend(["--bind", "127.0.0.1", "--frontend-dir", frontend]);
    args.extend(more);
    args
}

/// Starts a proxy that serves `frontend`; also the port it says its page is on.
async fn proxy(remote: u16, frontend: &Path, more: &[&str]) -> (Running, u16) {
    let remote = remote.to_string();
    let frontend = frontend.to_str().expect("a path");
    let running = start(&args(&remote, frontend, more));
    let shown = running.shows(&running.out, "/\n").await;
    let (_, address) = shown
        .split_once("\n  terminal   http://127.0.0.1:")
        .expect("the page's address");
    let port = address.trim_end_matches("/\n").parse().expect("a port");
    (running, port)
}

async fn get(port: u16, path: &str) -> String {
    let request = format!("GET {path} HTTP/1.1\r\nHost: h\r\nConnection: close\r\n\r\n");
    roundtrip(port, &request).await
}

#[tokio::test]
async fn the_front_page_opens_a_terminal_on_the_path() {
    let (_remote, port) = listener().await;
    let root = frontend(&[("vanilla-manifest.json", MANIFEST)]);
    let path = "/ws/</script>'\"&";
    let (running, port) = proxy(port, root.path(), &["--path", path]).await;
    let page = get(port, "/").await;
    assert!(page.starts_with("HTTP/1.1 200"), "{page}");
    assert!(
        page.contains("content-type: text/html; charset=utf-8"),
        "{page}"
    );
    for part in [
        "<title>uterm \u{2014} 127.0.0.1:",
        "<link rel='stylesheet' href='/static/assets/page-A.css'>",
        "<link rel='stylesheet' href='/static/assets/page-B.css'>",
        "/lib/xterm.js'",
        "/lib/addon-fit.js'",
        "<script type='module' src='/static/assets/terminal_script-A.js'></script>",
        "<div id='app'></div>",
        // As data: it neither ends the element nor the string it is in.
        r#""wsUrl": "/ws/\u003c/script>'\"&""#,
    ] {
        assert!(page.contains(part), "{part}: {page}");
    }
    assert_eq!(running.stop().await.0, 0);
}

#[tokio::test]
async fn a_half_closed_client_receives_the_static_file() {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpStream;

    let (_remote, port) = listener().await;
    let root = frontend(&[
        ("vanilla-manifest.json", MANIFEST),
        ("assets/page.js", "script"),
    ]);
    let (running, port) = proxy(port, root.path(), &[]).await;
    let mut client = within(TcpStream::connect(("127.0.0.1", port)))
        .await
        .expect("connected");
    client
        .write_all(b"GET /static/assets/page.js HTTP/1.1\r\nHost: h\r\n\r\n")
        .await
        .expect("sent");
    client.shutdown().await.expect("half closed");
    let mut answer = String::new();
    within(client.read_to_string(&mut answer))
        .await
        .expect("answered");
    assert!(answer.starts_with("HTTP/1.1 200"), "{answer}");
    assert!(answer.ends_with("script"), "{answer}");
    assert_eq!(running.stop().await.0, 0);
}

#[tokio::test]
async fn the_frontend_is_below_static_and_nothing_else_is() {
    let (_remote, port) = listener().await;
    let root = frontend(&[
        ("site/vanilla-manifest.json", MANIFEST),
        ("site/assets/a b.js", "script"),
        ("secret", "secret"),
    ]);
    let site = root.path().join("site");
    let (running, port) = proxy(port, &site, &[]).await;
    let file = get(port, "/static/assets/a%20b.js").await;
    assert!(file.starts_with("HTTP/1.1 200"), "{file}");
    assert!(
        file.contains("content-type: text/javascript; charset=utf-8"),
        "{file}"
    );
    assert!(file.ends_with("\r\n\r\nscript"), "{file}");
    for path in [
        "/static/../../secret",
        "/static/%2e%2e/secret",
        "/static/..%2fsecret",
        "/static/none.js",
        "/static/",
        "/assets/a%20b.js",
        "/other",
    ] {
        let answer = get(port, path).await;
        assert!(answer.starts_with("HTTP/1.1 404"), "{path}: {answer}");
        assert!(!answer.contains("secret"), "{path}: {answer}");
    }
    // The socket's path stays the socket's.
    let answer = get(port, "/ws/terminal").await;
    assert!(answer.starts_with("HTTP/1.1 426"), "{answer}");
    assert_eq!(running.stop().await.0, 0);
}

#[tokio::test]
async fn a_directory_without_the_terminal_is_refused_at_once() {
    for files in [
        &[][..],
        &[("vanilla-manifest.json", "{}")],
        &[("vanilla-manifest.json", "nonsense")],
    ] {
        let root = frontend(files);
        let directory = root.path().to_str().expect("a path");
        let (code, out, err) = uterm(&args("23", directory, &[])).await;
        assert_eq!((code, out.as_str()), (1, ""), "{files:?}");
        assert!(err.contains("no terminal page in"), "{err}");
    }
}
