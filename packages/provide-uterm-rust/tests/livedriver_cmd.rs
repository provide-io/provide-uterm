// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! The live driver's command line and its server role. Go
//! `livedriver/cmd_test.go` and `serve_test.go`.

// Reason: a test asserts by panicking, in its helpers as in its test functions.
#![allow(clippy::expect_used)]

mod cli_support;

use std::io::{BufRead as _, BufReader, Read as _};
use std::path::Path;
use std::process::{Child, Command, Stdio};

use cli_support::Captured;
use provide_uterm::cli::Console;
use provide_uterm::livedriver::run;
use serde_json::Value;
use tokio_util::sync::CancellationToken;

const DRIVER: &str = env!("CARGO_BIN_EXE_uterm-live-driver");

/// The exit code, the output and the errors of a run whose input has ended.
async fn driver(args: &[&str]) -> (i32, String, String) {
    let (out, err) = (Captured::default(), Captured::default());
    let console = Console::new(out.clone(), err.clone());
    let args = ["uterm-live-driver"].iter().chain(args);
    let shutdown = CancellationToken::new();
    let code = run(args, std::io::empty(), &console, &shutdown).await;
    (code, out.text(), err.text())
}

/// The one line there is.
fn only_line(out: &str) -> Value {
    assert_eq!(out.matches('\n').count(), 1, "{out}");
    serde_json::from_str(out).expect("JSON")
}

#[tokio::test]
async fn what_is_not_a_run_leaves_the_output_alone() {
    for (args, code) in [
        (&[][..], 1),
        (&["dance"], 1),
        (&["client"], 1),
        (&["client", "--base-url", "http://x"], 1),
        (&["serve", "--nonsense"], 1),
        (&["serve", "--config", "/no/such/file.toml"], 1),
    ] {
        let (got, out, err) = driver(args).await;
        assert_eq!((got, out.as_str()), (code, ""), "{args:?}: {err}");
        assert!(!err.is_empty(), "{args:?}");
    }
}

#[tokio::test]
async fn help_that_was_asked_for_is_the_output() {
    for args in [&["--help"][..], &["serve", "--help"], &["client", "--help"]] {
        let (code, out, err) = driver(args).await;
        assert_eq!((code, err.as_str()), (0, ""), "{args:?}");
        assert!(out.contains("Usage: uterm-live-driver"), "{args:?}: {out}");
    }
}

#[tokio::test]
async fn a_scenario_that_cannot_be_read_is_reported() {
    let dir = tempfile::tempdir().expect("a directory");
    let broken = dir.path().join("042_broken.json");
    std::fs::write(&broken, "{").expect("written");
    for (path, id) in [
        (broken.as_path(), "042_broken"),
        (Path::new("/none/7.json"), "7"),
    ] {
        let path = path.to_string_lossy();
        let args = ["client", "--base-url", "http://x", "--scenario", &path];
        let (code, out, _) = driver(&args).await;
        assert_eq!(code, 0, "there is a report");
        let report = only_line(&out);
        assert_eq!(report["scenario_id"], id);
        assert_eq!(report["status"], "error");
        assert!(report["error"].is_string());
    }
}

/// A driver process that is not left behind.
struct Served {
    child: Child,
    announced: Value,
}

impl Served {
    fn new(dir: &Path) -> Self {
        let config = dir.join("server.toml");
        let place = dir.display();
        let text = format!(
            "[recording]\ndirectory = \"{place}/r\"\n[profiles]\ndirectory = \"{place}/p\"\n\
             [[sessions]]\nsession_id = \"idle\"\nauto_start = false\n"
        );
        std::fs::write(&config, text).expect("written");
        let mut child = Command::new(DRIVER)
            .args(["serve", "--scenario", "ignored.json", "--config"])
            .arg(&config)
            .env_remove("UTERM_DEV_TOKEN_PATH")
            .env("TMPDIR", dir)
            .env("HOME", dir)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .expect("spawned");
        let output = child.stdout.as_mut().expect("piped");
        let mut line = String::new();
        let read = BufReader::new(output).read_line(&mut line);
        assert_ne!(read.expect("a line"), 0, "no announcement");
        let announced = serde_json::from_str(&line).expect("JSON");
        Self { child, announced }
    }

    /// Waits for it to end by itself: the code, and what else it has written.
    fn ends(mut self) -> (Option<i32>, String) {
        let mut rest = String::new();
        let output = self.child.stdout.as_mut().expect("piped");
        output.read_to_string(&mut rest).expect("read");
        (self.child.wait().expect("waited").code(), rest)
    }
}

impl Drop for Served {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_server_is_announced_and_goes_with_its_input() {
    let dir = tempfile::tempdir().expect("a directory");
    let place = dir.path().to_owned();
    let served = tokio::task::spawn_blocking(move || Served::new(&place));
    let mut served = served.await.expect("no panic");
    let line = served.announced.clone();
    let keys: Vec<_> = line.as_object().expect("an object").keys().collect();
    assert_eq!(
        keys,
        ["role", "language", "base_url", "token", "capabilities"]
    );
    assert_eq!(
        (&line["role"], &line["language"]),
        (&"server".into(), &"rust".into())
    );
    let (url, token) = (
        line["base_url"].as_str().expect("text"),
        line["token"].as_str().expect("text"),
    );
    assert!(url.starts_with("http://127.0.0.1:") && !url.ends_with(":0"));
    assert_eq!(token.split('.').count(), 3, "a JWT");

    let scenario = dir.path().join("001_t.json");
    let steps = r#"{"id":"001_t","steps":[{"id":"h","action":"health"}]}"#;
    std::fs::write(&scenario, steps).expect("written");
    let scenario = scenario.to_string_lossy();
    let args = [
        "client",
        "--base-url",
        url,
        "--token",
        token,
        "--scenario",
        &scenario,
    ];
    let (code, out, _) = driver(&args).await;
    let report = only_line(&out);
    assert_eq!((code, &report["status"]), (0, &"completed".into()));
    assert_eq!(report["steps"][0]["fields"]["status"], 200);

    drop(served.child.stdin.take());
    let ended = tokio::task::spawn_blocking(move || served.ends());
    assert_eq!(ended.await.expect("no panic"), (Some(0), String::new()));
    let left = std::fs::read_dir(dir.path()).expect("the directory");
    let names = left.map(|entry| entry.expect("an entry").file_name());
    let tokens = names.filter(|n| n.to_string_lossy().starts_with("uterm-live-driver"));
    assert_eq!(tokens.count(), 0, "the token went, too");
    let home = dir.path().join(".cache");
    assert!(!home.exists(), "a developer's own token is left alone");
}

#[cfg(unix)]
#[tokio::test(flavor = "multi_thread")]
async fn a_server_stops_at_a_signal() {
    let dir = tempfile::tempdir().expect("a directory");
    let ended = tokio::task::spawn_blocking(move || {
        let served = Served::new(dir.path());
        let id = served.child.id().to_string();
        let told = Command::new("kill").args(["-TERM", &id]).status();
        assert!(told.expect("kill").success());
        served.ends()
    });
    assert_eq!(ended.await.expect("no panic"), (Some(0), String::new()));
}
