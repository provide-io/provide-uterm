// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! `uterm gateway` and `uterm ssh-key`: the reference's
//! `tests/cli/test_cli_gateway.py`.

#![cfg(test)]
#![cfg(unix)]

mod cli_support;
mod server_support;

use std::fs;
use std::path::Path;

use cli_support::{start, uterm};
use provide_uterm::gateway::{GatewayKeys, HOST_KEY_FILE, PASS_KEY_FILE};
use provide_uterm::serverconfig::{ConfigValue, GatewayConfig};
use russh::keys::ssh_key::LineEnding;
use russh::keys::{key::safe_rng, Algorithm, HashAlg, PrivateKey};
use serde_json::{json, Value};
use server_support::{config, token, within, TestServer};
use tempfile::TempDir;
use tokio::io::{AsyncBufReadExt as _, AsyncReadExt as _, AsyncWriteExt as _, BufReader};
use tokio::net::{TcpListener, TcpStream};

/// What a command says that fails.
async fn failed(args: &[&str]) -> String {
    let (code, out, err) = uterm(args).await;
    assert_eq!((code, out.as_str()), (1, ""), "{err}");
    err
}

fn path(path: &Path) -> &str {
    path.to_str().unwrap()
}

// --- uterm gateway ---

#[tokio::test]
async fn init_says_what_the_server_has_to_know() {
    let home = tempfile::tempdir().unwrap();
    let directory = home.path().join("office");
    let (code, said, _) = uterm(&["gateway", "init", path(&directory)]).await;
    assert_eq!(code, 0);
    let keys = GatewayKeys::load(&directory).unwrap();
    let (_, rest) = said.split_once("[[auth.gateways]]").unwrap();
    let (lines, _) = rest.split_once("The fingerprint of").unwrap();
    let lines: toml::Value = toml::from_str(lines).unwrap();
    let public_key = keys.public_pem().unwrap();
    let expected = json!({"id": "office", "public_key": public_key});
    let gateway = serde_json::to_value(lines).unwrap();
    assert_eq!(gateway, expected);
    // And the server takes it.
    GatewayConfig::from_value(&ConfigValue::from(&gateway)).unwrap();
    assert!(said.contains(&keys.host_key_fingerprint()));
    assert!(said.contains(&keys.host_key_line().unwrap()));
    for name in [PASS_KEY_FILE, HOST_KEY_FILE] {
        let secret = fs::read_to_string(directory.join(name)).unwrap();
        assert!(!said.contains(secret.lines().nth(1).unwrap()));
    }

    // A directory that names no gateway gives a plain id.
    let plain = home.path().join("My Keys");
    let (_, said, _) = uterm(&["gateway", "init", path(&plain)]).await;
    assert!(said.contains("\nid = \"gateway\"\n"), "{said}");

    // Nothing is overwritten.
    let said = failed(&["gateway", "init", path(&directory)]).await;
    let file = directory.join(PASS_KEY_FILE);
    let there = "is there already, and stays as it is";
    assert_eq!(said, format!("error: {} {there}\n", file.display()));
    let still = GatewayKeys::load(&directory).unwrap();
    assert_eq!(still.public_pem().unwrap(), public_key);
}

#[tokio::test]
async fn run_says_what_is_wrong_before_it_begins() {
    let home = tempfile::tempdir().unwrap();
    GatewayKeys::create(home.path()).unwrap();
    let good = [
        ("--server", "https://uterm.example.com"),
        ("--id", "office"),
        ("--keys", path(home.path())),
        ("--ca", ""),
    ];
    for (option, wrong, said) in [
        ("--server", "http://uterm.example.com", "must be https"),
        ("--id", "Office", "a gateway's id is"),
        ("--ca", "missing.pem", "No such file"),
        ("--keys", "missing", "No such file"),
    ] {
        let mut args = vec!["gateway", "run"];
        for (name, value) in good {
            let value = if name == option { wrong } else { value };
            if !value.is_empty() {
                args.extend([name, value]);
            }
        }
        let shown = failed(&args).await;
        assert!(shown.contains(said), "{shown}");
    }
}

/// A Worker at the edge is such a server.
#[tokio::test]
async fn run_does_not_begin_before_a_server_without_ssh_login() {
    let home = tempfile::tempdir().unwrap();
    GatewayKeys::create(home.path()).unwrap();
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let asked = tokio::spawn(async move {
        let (mut stream, _) = listener.accept().await.unwrap();
        let mut asked = String::new();
        BufReader::new(&mut stream)
            .read_line(&mut asked)
            .await
            .unwrap();
        let answer = "HTTP/1.1 404 Not Found\r\nContent-Length: 9\r\n\r\nnot found";
        stream.write_all(answer.as_bytes()).await.unwrap();
        // It is asked no more than once.
        drop(listener);
        asked
    });
    let url = format!("http://127.0.0.1:{port}/x");
    let keys = path(home.path());
    let said = failed(&[
        "gateway", "run", "--server", &url, "--id", "office", "--keys", keys, "--port", "0",
    ])
    .await;
    assert_eq!(said, format!("error: {url} has no SSH login\n"));
    assert_eq!(asked.await.unwrap(), "POST /x/api/gateway/key HTTP/1.1\r\n");
}

#[tokio::test]
async fn run_lets_people_in_until_it_is_told_to_stop() {
    let home = tempfile::tempdir().unwrap();
    let keys = GatewayKeys::create(home.path()).unwrap();
    let running = start(&[
        "gateway",
        "run",
        "--server",
        "http://localhost:9/x/",
        "--id",
        "office",
        "--keys",
        path(home.path()),
        "--bind",
        "127.0.0.1",
        "--port",
        "0",
    ]);
    let said = running.shows(&running.out, "host key").await;
    let (_, rest) = said.split_once("ssh://127.0.0.1:").unwrap();
    let (port, _) = rest.split_once(' ').unwrap();
    let host_key = keys.host_key_fingerprint();
    assert_eq!(
        said,
        format!(
            "uterm gateway  ssh://127.0.0.1:{port}  ->  http://localhost:9/x\nhost key  {host_key}\n"
        )
    );
    let address = format!("127.0.0.1:{port}");
    let mut line = String::new();
    let stream = TcpStream::connect(&address).await.unwrap();
    let mut stream = BufReader::new(stream);
    within(stream.read_line(&mut line)).await.unwrap();
    assert!(line.starts_with("SSH-2.0-"), "{line}");
    drop(stream);
    assert_eq!(running.stop().await.0, 0);
    assert!(TcpStream::connect(&address).await.is_err());
}

// --- uterm ssh-key ---

/// The commands of somebody who is signed in at a server.
struct Account {
    url: String,
    home: TempDir,
}

impl Account {
    fn new(url: &str, token: &str) -> Self {
        let home = tempfile::tempdir().unwrap();
        fs::write(home.path().join("token"), token).unwrap();
        Self {
            url: url.to_owned(),
            home,
        }
    }

    /// The public half of `key`, in a file.
    fn file(&self, key: &PrivateKey, comment: &str) -> String {
        let mut key = key.public_key().clone();
        key.set_comment("");
        let line = key.to_openssh().unwrap();
        let file = self.home.path().join("id.pub");
        fs::write(&file, format!("{} {comment}\n", line.trim())).unwrap();
        path(&file).to_owned()
    }

    async fn call(&self, args: &[&str]) -> (i32, String, String) {
        let token = self.home.path().join("token");
        let mut all = vec!["ssh-key"];
        all.extend(args);
        all.extend(["--server", &self.url, "--token-file", path(&token)]);
        uterm(&all).await
    }

    async fn runs(&self, args: &[&str]) -> String {
        let (code, out, err) = self.call(args).await;
        assert_eq!((code, err.as_str()), (0, ""));
        out
    }

    async fn fails(&self, args: &[&str]) -> String {
        let (code, out, err) = self.call(args).await;
        assert_eq!((code, out.as_str()), (1, ""), "{err}");
        err
    }
}

fn new_key() -> PrivateKey {
    PrivateKey::random(&mut safe_rng(), Algorithm::Ed25519).unwrap()
}

fn fingerprint(key: &PrivateKey) -> String {
    key.fingerprint(HashAlg::Sha256).to_string()
}

/// A server that has an SSH gateway.
async fn server() -> TestServer {
    let home = tempfile::tempdir().unwrap();
    let keys = GatewayKeys::create(home.path()).unwrap();
    let gateway = json!({"id": "office", "public_key": keys.public_pem().unwrap()});
    let mut config = config();
    config.server.public_base_url = "https://uterm.example.com".to_owned();
    config.auth.gateways = vec![GatewayConfig::from_value(&ConfigValue::from(&gateway)).unwrap()];
    TestServer::start(config).await
}

#[tokio::test]
async fn a_person_adds_sees_and_removes_a_key() {
    let server = server().await;
    let key = new_key();
    let shown_key = fingerprint(&key);
    let alice = Account::new(&server.base_url, &token("alice", "operator", json!({})));
    assert_eq!(alice.runs(&["list"]).await, "no keys\n");
    let file = alice.file(&key, "alice on her laptop");
    let shown = alice.runs(&["add", &file]).await;
    let expected = format!("{shown_key}  alice on her laptop\n    alice (operator)\n");
    assert_eq!(shown, expected);
    assert_eq!(alice.runs(&["list"]).await, expected);
    let twice = alice.fails(&["add", &file]).await;
    assert_eq!(twice, "error: this key is registered already\n");
    let removed = format!("removed {shown_key}\n");
    assert_eq!(alice.runs(&["remove", &shown_key]).await, removed);
    let twice = alice.fails(&["remove", &shown_key]).await;
    assert_eq!(twice, "error: unknown SSH key\n");
    // By its file, and with a name of its own: the comment, else that of the
    // file.
    let long = "x".repeat(65);
    for (comment, name, called) in [
        ("", None, "  id\n"),
        ("x", Some("work"), "  work\n"),
        (long.as_str(), None, "  id\n"),
    ] {
        let file = alice.file(&key, comment);
        let mut args = vec!["add", &file];
        args.extend(name.into_iter().flat_map(|name| ["--name", name]));
        let shown = alice.runs(&args).await;
        assert!(shown.contains(called), "{shown}");
        assert_eq!(alice.runs(&["remove", &file]).await, removed);
    }
}

#[tokio::test]
async fn an_admin_adds_a_key_for_a_program() {
    let server = server().await;
    let key = new_key();
    let root = Account::new(&server.base_url, &token("root", "admin", json!({})));
    let alice = Account::new(&server.base_url, &token("alice", "operator", json!({})));
    let file = root.file(&key, "deploy");
    let given = [
        "--subject",
        "deploy-bot",
        "--role",
        "viewer",
        "--days",
        "30",
    ];
    let mut all = vec!["add", &file];
    all.extend(given);
    let refused = "error: admin role required\n";
    assert_eq!(alice.fails(&all).await, refused);
    for left_out in [2, 4, 6] {
        let mut some = all.clone();
        some.drain(left_out..left_out + 2);
        assert_eq!(
            root.fails(&some).await,
            "error: a key for somebody else needs --subject, --role and --days\n"
        );
    }
    let day = || {
        let until = jiff::Timestamp::now() + jiff::SignedDuration::from_hours(30 * 24);
        until.strftime("%Y-%m-%d").to_string()
    };
    let before = day();
    let shown = root.runs(&all).await;
    let expected = |until: &str| {
        let key = fingerprint(&key);
        format!("{key}  deploy\n    deploy-bot (viewer), until {until}\n")
    };
    assert!(
        [expected(&before), expected(&day())].contains(&shown),
        "{shown}"
    );
    assert_eq!(root.runs(&["list"]).await, "no keys\n");
    assert_eq!(root.runs(&["list", "--all"]).await, shown);
    assert_eq!(alice.fails(&["list", "--all"]).await, refused);
}

/// A server that answers with these bytes, and what it was asked.
async fn answers(answer: String) -> (String, tokio::task::JoinHandle<Vec<String>>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    let serving = tokio::spawn(async move {
        let (mut stream, _) = listener.accept().await.unwrap();
        let mut request = Vec::new();
        while !request.ends_with(b"\r\n\r\n") {
            request.push(stream.read_u8().await.unwrap());
        }
        stream.write_all(answer.as_bytes()).await.unwrap();
        let request = String::from_utf8(request).unwrap();
        request.lines().map(str::to_owned).collect()
    });
    (url, serving)
}

#[tokio::test]
async fn a_private_key_never_leaves_the_machine() {
    let (url, asked) = answers(String::new()).await;
    let anybody = Account::new(&url, "token");
    let file = anybody.home.path().join("id");
    let private = new_key().to_openssh(LineEnding::LF).unwrap();
    fs::write(&file, private.as_bytes()).unwrap();
    for action in ["add", "remove"] {
        let said = anybody.fails(&[action, path(&file)]).await;
        let begin = format!("error: {}: ", file.display());
        assert!(
            said.starts_with(&begin) && said.contains("private"),
            "{said}"
        );
    }
    let missing = anybody.home.path().join("missing");
    let said = anybody.fails(&["add", path(&missing)]).await;
    assert!(said.contains("No such file"), "{said}");
    assert!(!asked.is_finished());
    asked.abort();
}

#[tokio::test]
async fn a_token_goes_to_no_unsafe_address() {
    for url in [
        "http://uterm.example.com",
        "ftp://127.0.0.1",
        "https://h/?x",
    ] {
        let said = Account::new(url, "token").fails(&["list"]).await;
        assert!(
            said.starts_with("error: the server's address must be "),
            "{said}"
        );
    }
    let nobody = Account::new("https://h", "");
    let said = nobody.fails(&["list"]).await;
    assert_eq!(said, "error: sign in first: give --token or --token-file\n");
    let said = nobody
        .fails(&["list", "--token", "x", "--ca", "missing"])
        .await;
    assert!(said.contains("No such file"), "{said}");
}

#[tokio::test]
async fn why_it_did_not_work() {
    let rows = [
        (
            404,
            json!({"detail": "Not Found"}),
            "this server has no SSH gateway",
        ),
        (502, json!(["x"]), "the server answers 502"),
        (422, json!({"detail": "a\x1b[2Jb"}), "a[2Jb"),
        (422, json!({}), "the server answers 422"),
        (200, Value::Null, "no keys"),
    ];
    for (status, body, said) in rows {
        let body = body.to_string();
        let length = body.len();
        let head = format!("HTTP/1.1 {status} X\r\nContent-Length: {length}\r\n\r\n");
        let (url, asked) = answers(head + &body).await;
        let account = Account::new(&format!("{url}/"), "tok");
        if status == 200 {
            assert_eq!(account.runs(&["list"]).await, format!("{said}\n"));
        } else {
            let shown = account.fails(&["list"]).await;
            assert_eq!(shown, format!("error: {said}\n"));
        }
        let asked = within(asked).await.unwrap();
        assert_eq!(asked[0], "GET /api/ssh-keys HTTP/1.1");
        assert!(
            asked.contains(&"authorization: Bearer tok".to_owned()),
            "{asked:?}"
        );
    }
    let (url, asked) = answers(String::new()).await;
    let said = Account::new(&url, "tok").fails(&["list"]).await;
    assert_eq!(said, format!("error: {url} does not answer\n"));
    asked.await.unwrap();
}

#[tokio::test]
async fn a_key_that_is_not_good_any_more_says_so() {
    let key = |why: Value| {
        json!({
            "fingerprint": "SHA256:x", "name": "a", "subject_id": "alice", "role": "viewer",
            "expires_at": null, "refused": why,
        })
    };
    let keys = [
        json!(null),
        json!("idle_key"),
        json!("expired_key"),
        json!("other"),
    ];
    let body = Value::from_iter(keys.map(key)).to_string();
    let length = body.len();
    let head = format!("HTTP/1.1 200 OK\r\nContent-Length: {length}\r\n\r\n");
    let (url, _asked) = answers(head + &body).await;
    let shown = Account::new(&url, "tok").runs(&["list"]).await;
    let shown: Vec<&str> = shown.lines().filter(|line| line.starts_with(' ')).collect();
    let expected = [
        "    alice (viewer)",
        "    alice (viewer); NOT GOOD until its holder signs in",
        "    alice (viewer); EXPIRED",
        "    alice (viewer); other",
    ];
    assert_eq!(shown, expected);
}
