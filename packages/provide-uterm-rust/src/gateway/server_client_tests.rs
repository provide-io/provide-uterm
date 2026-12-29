// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! What an SSH gateway asks of the server, and what it makes of strange
//! answers.

use std::collections::HashMap;
use std::sync::{Mutex, PoisonError};
use std::time::Duration;

use futures_util::{SinkExt as _, StreamExt as _};
use serde_json::json;
use tokio::io::{AsyncRead, AsyncReadExt as _, AsyncWrite, AsyncWriteExt as _};
use tokio::net::TcpListener;
use tokio::task::JoinHandle;
use tokio_tungstenite::tungstenite::handshake::server::{Request, Response};

use super::*;
use crate::hub::ManualClock;
use crate::serverauth::gateway_pass::{
    GatewayKey, GatewayPass, PassRequest, PassRules, PassVerifier,
};

const NOW: f64 = 1_800_000_000.5;
const WAIT: Duration = Duration::from_secs(10);

fn visitor() -> Visitor {
    Visitor {
        fingerprint: format!("SHA256:{}", "A".repeat(43)),
        address: "192.0.2.7".to_owned(),
    }
}

fn answer(status: u16, body: &[u8], headers: &[&str]) -> Vec<u8> {
    let mut lines = vec![
        format!("HTTP/1.1 {status} X"),
        format!("Content-Length: {}", body.len()),
        "Connection: close".to_owned(),
    ];
    lines.extend(headers.iter().map(|header| (*header).to_owned()));
    let mut answer = format!("{}\r\n\r\n", lines.join("\r\n")).into_bytes();
    answer.extend(body);
    answer
}

fn said(status: u16, body: &Value) -> Vec<u8> {
    answer(status, body.to_string().as_bytes(), &[])
}

/// Answers every request with the same bytes, and keeps what it was asked.
struct Fake {
    url: String,
    asked: Arc<Mutex<Vec<String>>>,
    task: JoinHandle<()>,
}

impl Drop for Fake {
    fn drop(&mut self) {
        self.task.abort();
    }
}

/// `hangs` keeps the connection open after the answer.
async fn exchange<S: AsyncRead + AsyncWrite + Unpin>(
    mut stream: S,
    answer: Vec<u8>,
    hangs: bool,
    asked: Arc<Mutex<Vec<String>>>,
) {
    let mut request = Vec::new();
    while !request.ends_with(b"\r\n\r\n") {
        let Ok(byte) = stream.read_u8().await else {
            return;
        };
        request.push(byte);
    }
    asked
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .push(String::from_utf8(request).unwrap());
    let _ = stream.write_all(&answer).await;
    let _ = stream.flush().await;
    if hangs {
        std::future::pending::<()>().await;
    }
    let _ = stream.shutdown().await;
}

impl Fake {
    async fn new(answer: Vec<u8>) -> Self {
        Self::start(answer, false, None).await
    }

    async fn start(answer: Vec<u8>, hangs: bool, tls: Option<tokio_rustls::TlsAcceptor>) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let scheme = if tls.is_some() { "https" } else { "http" };
        let asked: Arc<Mutex<Vec<String>>> = Arc::default();
        let kept = Arc::clone(&asked);
        let task = tokio::spawn(async move {
            loop {
                let (stream, _) = listener.accept().await.unwrap();
                let (answer, tls, kept) = (answer.clone(), tls.clone(), Arc::clone(&kept));
                tokio::spawn(async move {
                    match tls {
                        Some(tls) => {
                            if let Ok(stream) = tls.accept(stream).await {
                                exchange(stream, answer, hangs, kept).await;
                            }
                        }
                        None => exchange(stream, answer, hangs, kept).await,
                    }
                });
            }
        });
        Self {
            url: format!("{scheme}://{address}"),
            asked,
            task,
        }
    }

    fn asked(&self) -> Vec<String> {
        let asked = self.asked.lock().unwrap_or_else(PoisonError::into_inner);
        asked.clone()
    }
}

/// A client of the server at `url`, and what checks its passes.
fn client(url: &str, ca: Option<&Path>) -> (ServerClient, PassVerifier) {
    let signer = GatewaySigner::generate().unwrap();
    let key = GatewayKey::from_pem(&signer.public_pem().unwrap()).unwrap();
    let clock = Arc::new(ManualClock::new(NOW));
    clock.set_step(0.0);
    let client = ServerClient::new(url, "office", signer, ca, clock).unwrap();
    let verifier = PassVerifier::new(PassRules {
        gateways: HashMap::from([("office".to_owned(), key)]),
        audience: client.server.origin.clone(),
        clock_skew_s: 0,
        started_at: NOW - 1000.0,
    });
    (client.waiting(WAIT), verifier)
}

fn check(
    verifier: &PassVerifier,
    request: &str,
    door: Door,
    session_id: Option<&str>,
) -> GatewayPass {
    let header = request.lines().find_map(|line| {
        let (name, value) = line.split_once(": ")?;
        name.eq_ignore_ascii_case("authorization")
            .then(|| value.to_owned())
    });
    let request = PassRequest {
        authorization: &[header.unwrap()],
        other_credentials: false,
        door,
        session_id,
        now: NOW,
    };
    verifier.verify(&request, |_| true).unwrap()
}

/// All three doors, one after the other.
async fn knock(client: &ServerClient) -> [Result<(), Refusal>; 3] {
    let by = visitor();
    let known = client.is_known(&by).await;
    let person = client.person(&by).await;
    let opened = client.open(&by, "s").await;
    [known.map(|_| ()), person.map(|_| ()), opened.map(|_| ())]
}

// --- where it goes ---

#[test]
fn a_pass_goes_to_no_unsafe_address() {
    let url = "the server's address must be an http(s) URL without a user, a query or a fragment";
    for (address, said) in [
        (
            "http://uterm.example.com",
            "the server's address must be https, unless its host is loopback",
        ),
        ("ftp://127.0.0.1", url),
        ("", url),
        ("https://a@b.example", url),
        ("https://h/?x", url),
    ] {
        let signer = GatewaySigner::generate().unwrap();
        let clock = Arc::new(ManualClock::new(NOW));
        let refused = ServerClient::new(address, "office", signer, None, clock);
        assert_eq!(refused.err().unwrap().to_string(), said, "{address}");
    }
}

#[test]
fn an_id_that_no_server_takes_is_refused() {
    for id in ["", "Office", "-x", &"a".repeat(64)] {
        let signer = GatewaySigner::generate().unwrap();
        let clock = Arc::new(ManualClock::new(NOW));
        let refused = ServerClient::new("https://uterm.example.com", id, signer, None, clock);
        assert_eq!(
            refused.err().unwrap().to_string(),
            "a gateway's id is 1 to 63 of a-z, 0-9 and -, and does not begin with -"
        );
    }
}

#[test]
fn the_page_for_keys_is_below_the_address_of_the_server() {
    for (address, url) in [
        (
            "https://Uterm.example.com:443/base/",
            "https://uterm.example.com/base",
        ),
        ("https://h.example/X", "https://h.example/X"),
        ("https://h.example/a/b//", "https://h.example/a/b"),
        ("https://h.example/", "https://h.example"),
        ("https://h.example", "https://h.example"),
    ] {
        let (client, _) = client(address, None);
        assert_eq!(client.url(), url);
        assert_eq!(client.keys_page(), format!("{url}/app/ssh-keys"));
    }
}

#[test]
fn an_authority_that_cannot_be_used_is_no_authority() {
    let directory = tempfile::tempdir().unwrap();
    let empty = directory.path().join("empty.pem");
    std::fs::write(&empty, "").unwrap();
    let broken = directory.path().join("broken.pem");
    let text = "-----BEGIN CERTIFICATE-----\nAAAA\n-----END CERTIFICATE-----\n";
    std::fs::write(&broken, text).unwrap();
    for file in [&directory.path().join("missing.pem"), &empty, &broken] {
        let refused = Server::new("https://h.example", Some(file)).unwrap_err();
        let said = refused.to_string();
        assert!(said.starts_with(&format!("{}: ", file.display())), "{said}");
    }
}

// --- the questions ---

#[tokio::test]
async fn each_question_carries_a_pass_of_its_own() {
    let server = Fake::new(said(200, &json!({"known": true}))).await;
    let (client, verifier) = client(&server.url, None);
    assert_eq!(client.is_known(&visitor()).await, Ok(true));
    assert_eq!(client.is_known(&visitor()).await, Ok(true));
    let asked = server.asked();
    assert!(asked[0].starts_with("POST /api/gateway/key HTTP/1.1\r\n"));
    let first = check(&verifier, &asked[0], Door::Key, None);
    let second = check(&verifier, &asked[1], Door::Key, None);
    assert_ne!(first.pass_id, second.pass_id);
    let by = visitor();
    assert_eq!(
        (first.fingerprint, first.address),
        (by.fingerprint, by.address)
    );
    let issued = 1_800_000_000;
    assert_eq!((first.issued_at, first.expires_at), (issued, issued + 30));
}

#[tokio::test]
async fn who_somebody_is() {
    let row = json!({"session_id": "s", "display_name": "S"});
    let answer = json!({"subject": "alice", "role": "viewer", "sessions": [row]});
    let server = Fake::new(said(200, &answer)).await;
    let (client, verifier) = client(&server.url, None);
    let person = Doors::person(&client, &visitor()).await.unwrap();
    assert_eq!(
        (person.subject.as_str(), person.role.as_str()),
        ("alice", "viewer")
    );
    assert_eq!(
        person.sessions,
        [OpenSession {
            id: "s".to_owned(),
            name: "S".to_owned(),
        }]
    );
    let asked = server.asked().remove(0);
    assert!(asked.starts_with("GET /api/gateway/sessions HTTP/1.1\r\n"));
    let asked_plain = asked.to_lowercase();
    assert!(asked_plain.contains("\r\naccept-encoding: identity\r\n"));
    check(&verifier, &asked, Door::Sessions, None);
}

#[tokio::test]
async fn an_answer_may_be_long_but_not_longer() {
    for (more, known) in [(0, Ok(true)), (1, Err(Refusal::NoAnswer))] {
        let room = 4 * 1024 * 1024 + more;
        let known_so = r#"{"known": true}"#;
        let body = " ".repeat(room - known_so.len()) + known_so;
        let server = Fake::new(answer(200, body.as_bytes(), &[])).await;
        let (client, _) = client(&server.url, None);
        assert_eq!(client.is_known(&visitor()).await, known);
    }
}

#[tokio::test]
async fn the_key_is_not_known() {
    let server = Fake::new(said(200, &json!({"known": false}))).await;
    let (client, _) = client(&server.url, None);
    assert_eq!(client.is_known(&visitor()).await, Ok(false));
}

#[tokio::test]
async fn nobody_is_let_in_who_may_not() {
    let server = Fake::new(said(401, &json!({"detail": "authentication required"}))).await;
    let (client, _) = client(&server.url, None);
    // At the first door it is the gateway that is not let in, which says nothing
    // about the key.
    let refused = [
        Err(Refusal::NoAnswer),
        Err(Refusal::NotLetIn),
        Err(Refusal::NotLetIn),
    ];
    assert_eq!(knock(&client).await, refused);
}

/// Only at the third door is it about the session.
#[tokio::test]
async fn a_session_may_be_for_others() {
    let server = Fake::new(said(403, &json!({"detail": "insufficient privileges"}))).await;
    let (client, _) = client(&server.url, None);
    let refused = [
        Err(Refusal::NoAnswer),
        Err(Refusal::NoAnswer),
        Err(Refusal::NotOpened),
    ];
    assert_eq!(knock(&client).await, refused);
}

/// The session is one that a server may no longer have, at the third door.
#[tokio::test]
async fn a_server_may_have_no_ssh_login() {
    for not_found in [
        said(404, &json!({"detail": "Not Found"})),
        said(
            404,
            &json!({"known": true, "subject": "a", "role": "viewer", "sessions": []}),
        ),
        answer(404, b"not found", &[]),
        answer(404, b"", &[]),
    ] {
        let server = Fake::new(not_found).await;
        let (client, _) = client(&server.url, None);
        let refused = [
            Err(Refusal::NoSshLogin),
            Err(Refusal::NoSshLogin),
            Err(Refusal::NoAnswer),
        ];
        assert_eq!(knock(&client).await, refused);
    }
}

#[tokio::test]
async fn what_is_no_answer_is_never_taken_for_a_yes() {
    let person = |more: Value| {
        let mut all = json!({
            "known": true, "subject": "alice", "role": "viewer", "sessions": [],
        });
        for (name, value) in more.as_object().unwrap() {
            all[name] = value.clone();
        }
        all
    };
    let good = person(json!({}));
    let text = good.to_string();
    let redirect = answer(302, text.as_bytes(), &["Location: /api/gateway/elsewhere"]);
    let packed = answer(200, text.as_bytes(), &["Content-Encoding: deflate"]);
    let mut answers = vec![
        said(429, &json!({"detail": "too many requests"})),
        said(500, &good),
        said(
            503,
            &json!({"detail": "the server has just started: try again in a moment"}),
        ),
        said(201, &good),
        redirect,
        packed,
        answer(200, b"known", &[]),
        answer(200, "[".repeat(100_000).as_bytes(), &[]),
        Vec::new(),
        b"SSH-2.0-x\r\n".to_vec(),
    ];
    for body in [
        json!({}),
        json!([]),
        json!(null),
        person(json!({"known": "true", "subject": 5})),
        person(json!({"known": 1, "role": null})),
        person(json!({"known": null, "sessions": null})),
        person(json!({"known": [], "sessions": ["s"]})),
        person(json!({"known": {}, "sessions": [{"session_id": "s"}]})),
        person(json!({"known": 0, "sessions": [{"session_id": 5, "display_name": "S"}]})),
        person(json!({"known": "", "sessions": [{"session_id": "s", "display_name": 5}]})),
    ] {
        answers.push(said(200, &body));
    }
    for (at, answer) in answers.into_iter().enumerate() {
        let server = Fake::new(answer).await;
        let (client, _) = client(&server.url, None);
        let refused = [Err(Refusal::NoAnswer); 3];
        assert_eq!(knock(&client).await, refused, "{at}");
        // No redirect was followed.
        assert_eq!(server.asked().len(), 3, "{at}");
    }
}

#[tokio::test]
async fn an_answer_that_never_ends_is_not_waited_for() {
    let begun = b"HTTP/1.1 200 OK\r\nContent-Length: 100\r\n\r\n{".to_vec();
    let server = Fake::start(begun, true, None).await;
    let (client, _) = client(&server.url, None);
    let client = client.waiting(Duration::from_millis(100));
    assert_eq!(client.is_known(&visitor()).await, Err(Refusal::NoAnswer));
    let silent = Fake::start(Vec::new(), true, None).await;
    let (client, _) = self::client(&silent.url, None);
    let client = client.waiting(Duration::from_millis(100));
    assert_eq!(knock(&client).await, [Err(Refusal::NoAnswer); 3]);
}

#[tokio::test]
async fn a_server_that_is_not_there_gives_no_answer() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    drop(listener);
    let (client, _) = client(&url, None);
    assert_eq!(knock(&client).await, [Err(Refusal::NoAnswer); 3]);
}

#[tokio::test]
async fn a_terminal_may_send_much_at_once_but_not_more() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}/base", listener.local_addr().unwrap());
    let serving = tokio::spawn(async move {
        let (stream, _) = listener.accept().await.unwrap();
        let mut path = String::new();
        #[allow(clippy::result_large_err)] // The type is the library's.
        let callback = |request: &Request, response: Response| {
            path = request.uri().path().to_owned();
            Ok(response)
        };
        let mut socket = tokio_tungstenite::accept_hdr_async(stream, callback)
            .await
            .unwrap();
        for more in [0, 1] {
            let text = "x".repeat(MAX_FRAME_BYTES + more);
            let _ = socket.send(Message::text(text)).await;
        }
        path
    });
    let (client, _) = client(&url, None);
    let mut terminal = client.open(&visitor(), "s").await.unwrap();
    let first = terminal.next().await.unwrap().unwrap();
    assert_eq!(first.len(), MAX_FRAME_BYTES);
    assert!(terminal.next().await.unwrap().is_err());
    drop(terminal);
    assert_eq!(serving.await.unwrap(), "/base/ws/browser/s/term");
}

// --- the certificate ---

#[tokio::test]
async fn the_certificate_is_checked_at_every_door() {
    let ca_key = rcgen::KeyPair::generate().unwrap();
    let mut ca = rcgen::CertificateParams::new(Vec::new()).unwrap();
    ca.is_ca = rcgen::IsCa::Ca(rcgen::BasicConstraints::Unconstrained);
    let authority = ca.self_signed(&ca_key).unwrap();
    let issuer = rcgen::Issuer::new(ca, ca_key);
    let key = rcgen::KeyPair::generate().unwrap();
    let leaf = rcgen::CertificateParams::new(vec!["127.0.0.1".to_owned()]).unwrap();
    let leaf = leaf.signed_by(&key, &issuer).unwrap();
    let provider = Arc::new(rustls::crypto::aws_lc_rs::default_provider());
    let config = rustls::ServerConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()
        .unwrap()
        .with_no_client_auth()
        .with_single_cert(
            vec![leaf.der().clone()],
            rustls::pki_types::PrivateKeyDer::try_from(key.serialize_der()).unwrap(),
        )
        .unwrap();
    let tls = tokio_rustls::TlsAcceptor::from(Arc::new(config));
    let server = Fake::start(said(200, &json!({"known": true})), false, Some(tls)).await;

    let (stranger, _) = client(&server.url, None);
    assert_eq!(knock(&stranger).await, [Err(Refusal::NoAnswer); 3]);
    assert_eq!(server.asked(), Vec::<String>::new());

    let directory = tempfile::tempdir().unwrap();
    let file = directory.path().join("ca.pem");
    std::fs::write(&file, authority.pem()).unwrap();
    let (friend, _) = client(&server.url, Some(&file));
    assert_eq!(friend.is_known(&visitor()).await, Ok(true));
    let refused = friend.open(&visitor(), "s").await;
    assert_eq!(refused.err(), Some(Refusal::NoAnswer));
    assert_eq!(server.asked().len(), 2);
}
