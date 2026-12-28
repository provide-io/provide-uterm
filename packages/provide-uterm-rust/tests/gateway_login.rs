// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Logging in with an SSH key: a gateway in front of a server, both of them
//! real. The reference's `tests/gateway/test_ssh_login.py`.

#![cfg(test)]

mod gateway_login_kit;
mod server_support;
mod server_ws_kit;

use std::sync::Arc;
use std::time::{Duration, Instant};

use gateway_login_kit::{new_key, open, prints, typed, Live, Visitor};
use provide_uterm::gateway::GatewayKeys;
use russh::client::{self, AuthResult};
use russh::keys::ssh_key::EcdsaCurve;
use russh::keys::{key::safe_rng, Algorithm, HashAlg, PrivateKey, PrivateKeyWithHashAlg};
use russh::ChannelMsg;
use serde_json::json;
use server_support::within;
use server_ws_kit::{hub, worker};
use tokio::io::{AsyncBufReadExt as _, AsyncReadExt as _, BufReader};
use tokio::net::{TcpListener, TcpStream};

const GREETING: &str = "Signed in as alice (operator)\r\n";
const NOT_LET_IN: &str = "The server does not let you in with this key.\r\n";
const CANNOT_ASK: &str = "The server cannot be asked at the moment. Please try again later.";

// --- in ---

#[tokio::test]
async fn a_known_key_opens_the_session_that_the_user_name_says() {
    let live = Live::start().await;
    let mut worker = worker(&live.server, "alices").await;
    worker
        .send(json!({"type": "worker_hello", "input_mode": "open"}))
        .await;
    let key = new_key();
    live.add_key(&key, "alice", "operator").await;
    let visitor = live.login(&key, "alices").await;
    let mut shell = visitor.shell().await;
    assert_eq!(shell.until("\r\n").await, GREETING);
    server_ws_kit::eventually("the browser", || {
        hub(&live.server).browser_count("alices") == 1
    })
    .await;
    prints(&mut worker, "hällo 😀").await;
    shell.until("hällo 😀").await;
    shell.types("grüße 😀\r").await;
    typed(&mut worker, "grüße 😀\r").await;

    // The end of the input ends the visit.
    shell.channel.eof().await.unwrap();
    assert_eq!(shell.end().await.1, Some(0));
    server_ws_kit::eventually("nobody", || hub(&live.server).browser_count("alices") == 0).await;
}

#[tokio::test]
async fn without_a_name_the_sessions_are_shown_that_one_may_open() {
    let live = Live::start().await;
    let mut worker = worker(&live.server, "lobby").await;
    let key = new_key();
    live.add_key(&key, "alice", "operator").await;
    for user in ["nobody", "bobs", ""] {
        let visitor = live.login(&key, user).await;
        let mut shell = visitor.shell().await;
        let listed = "The sessions you may open:\r\n   1  alices\r\n   2  lobby\r\n";
        let shown = shell.until("leave: ").await;
        assert_eq!(shown, format!("{GREETING}{listed}Number, or q to leave: "));
        if user.is_empty() {
            shell.types("q\r").await;
            assert_eq!(shell.end().await, ("q\r\n".to_owned(), Some(0)));
        } else {
            shell.types("2\r").await;
            let found = || hub(&live.server).browser_count("lobby") == 1;
            server_ws_kit::eventually("the browser", found).await;
            prints(&mut worker, "[lobby]").await;
            shell.until("[lobby]").await;
            drop((shell, visitor));
            let gone = || hub(&live.server).browser_count("lobby") == 0;
            server_ws_kit::eventually("nobody", gone).await;
        }
    }
}

#[tokio::test]
async fn the_second_of_two_keys_gets_in() {
    let live = Live::start().await;
    let (stranger, known) = (new_key(), new_key());
    live.add_key(&known, "alice", "operator").await;
    let mut visitor = live.connect().await;
    assert!(!visitor.tries(&stranger, "x").await);
    assert!(visitor.tries(&known, "x").await);
    visitor.shell().await.until(GREETING).await;
    // It is said once, before any key.
    let page = format!(
        "Sign in and look at {}/app/ssh-keys\r\n",
        live.server.base_url
    );
    let banners = visitor.banners();
    assert_eq!(banners.len(), 1);
    assert!(banners[0].ends_with(&page), "{banners:?}");
}

#[tokio::test]
async fn every_kind_of_key_that_is_taken_gets_in() {
    let live = Live::start().await;
    let ecdsa = |curve| Algorithm::Ecdsa { curve };
    let rsa = |bits| {
        let pair = russh::keys::ssh_key::private::RsaKeypair::random(&mut safe_rng(), bits);
        PrivateKey::from(pair.unwrap())
    };
    let random = |kind| PrivateKey::random(&mut safe_rng(), kind).unwrap();
    // About one Ed25519 key in 43 ends in what reads as space.
    let spaced = std::iter::repeat_with(new_key).find(|key| {
        let blob = key.public_key().to_bytes().unwrap();
        blob.last().is_some_and(u8::is_ascii_whitespace)
    });
    for key in [
        random(ecdsa(EcdsaCurve::NistP256)),
        random(ecdsa(EcdsaCurve::NistP384)),
        random(ecdsa(EcdsaCurve::NistP521)),
        rsa(3072),
        spaced.unwrap(),
    ] {
        live.add_key(&key, "alice", "operator").await;
        let visitor = live.login(&key, "x").await;
        visitor.shell().await.until(GREETING).await;
    }
}

#[tokio::test]
async fn an_admin_is_no_more_than_operator_here() {
    let live = Live::start().await;
    let key = new_key();
    live.add_key(&key, "root", "admin").await;
    let visitor = live.login(&key, "x").await;
    let shown = visitor.shell().await.until("\r\n").await;
    assert_eq!(shown, "Signed in as root (operator)\r\n");
}

#[tokio::test]
async fn a_removed_key_ends_the_session_it_opened() {
    let live = Live::start().await;
    let mut worker = worker(&live.server, "lobby").await;
    let (key, other) = (new_key(), new_key());
    live.add_key(&key, "alice", "operator").await;
    live.add_key(&other, "alice", "operator").await;
    let visitor = live.login(&key, "lobby").await;
    let kept = live.login(&other, "lobby").await;
    let (mut shell, mut still) = (visitor.shell().await, kept.shell().await);
    server_ws_kit::eventually("both", || hub(&live.server).browser_count("lobby") == 2).await;
    prints(&mut worker, "one").await;
    shell.until("one").await;
    still.until("one").await;

    live.remove_key(&key).await;
    let removed = Instant::now();
    let said = "The server has ended this connection: ";
    shell.until(said).await;
    let end = shell.end().await;
    assert_eq!(end, ("this SSH key was removed\r\n".to_owned(), Some(1)));
    assert!(removed.elapsed() < Duration::from_secs(2));
    // The SSH connection is still there, but it opens nothing any more.
    let again = visitor.shell().await.end().await;
    assert_eq!(again, (NOT_LET_IN.to_owned(), Some(1)));
    prints(&mut worker, "two").await;
    still.until("two").await;
}

#[tokio::test]
async fn whoever_runs_the_gateway_ends_every_visit_with_it() {
    let mut live = Live::start().await;
    let key = new_key();
    live.add_key(&key, "alice", "operator").await;
    let visitor = live.login(&key, "x").await;
    let mut shell = visitor.shell().await;
    shell.until("leave: ").await;
    live.stop.take().unwrap().send(()).unwrap();
    shell.end().await;
}

#[tokio::test]
async fn the_terminal_says_which_colours_it_has() {
    let live = Live::start().await;
    let mut worker = worker(&live.server, "lobby").await;
    let key = new_key();
    live.add_key(&key, "alice", "operator").await;
    for (truecolor, shown) in [(true, "\x1b[38;2;255;0;0mx"), (false, "\x1b[38;5;196mx")] {
        let visitor = live.login(&key, "lobby").await;
        let mut shell = visitor.shell_with(truecolor).await;
        let found = || hub(&live.server).browser_count("lobby") == 1;
        server_ws_kit::eventually("the browser", found).await;
        prints(&mut worker, "\x1b[38;2;255;0;0mx").await;
        shell.until(shown).await;
        drop((shell, visitor));
        let gone = || hub(&live.server).browser_count("lobby") == 0;
        server_ws_kit::eventually("nobody", gone).await;
    }
}

/// The `ssh` that people use, where there is one.
#[cfg(unix)]
#[tokio::test]
async fn the_client_of_openssh_gets_in() {
    use std::os::unix::fs::PermissionsExt as _;
    use tokio::io::AsyncWriteExt as _;

    let path = std::env::var_os("PATH").unwrap_or_default();
    let mut places = std::env::split_paths(&path);
    let Some(ssh) = places.find_map(|place| Some(place.join("ssh")).filter(|ssh| ssh.is_file()))
    else {
        return;
    };
    let live = Live::start().await;
    let mut worker = worker(&live.server, "lobby").await;
    let input = json!({"type": "worker_hello", "input_mode": "open"});
    worker.send(input).await;
    let home = tempfile::tempdir().unwrap();
    let (known, stranger) = (new_key(), new_key());
    live.add_key(&known, "alice", "operator").await;
    let hosts = home.path().join("known_hosts");
    let host_key = live.keys.host_key_line().unwrap();
    std::fs::write(&hosts, format!("[127.0.0.1]:{} {host_key}\n", live.port)).unwrap();
    let start = |key: &PrivateKey, name: &str| {
        let file = home.path().join(name);
        let text = key.to_openssh(russh::keys::ssh_key::LineEnding::LF);
        std::fs::write(&file, text.unwrap().as_bytes()).unwrap();
        std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o600)).unwrap();
        let mut ssh = tokio::process::Command::new(&ssh);
        ssh.env_clear()
            .env("HOME", home.path())
            .env("TERM", "xterm");
        ssh.args(["-F", "none", "-tt", "-o", "BatchMode=yes"]);
        ssh.args([
            "-o",
            "StrictHostKeyChecking=yes",
            "-o",
            "IdentityAgent=none",
        ]);
        ssh.args([
            "-o",
            "IdentitiesOnly=yes",
            "-o",
            "GlobalKnownHostsFile=none",
        ]);
        ssh.arg("-o")
            .arg(format!("UserKnownHostsFile={}", hosts.display()));
        ssh.arg("-p").arg(live.port.to_string());
        ssh.arg("-i").arg(&file).arg("lobby@127.0.0.1");
        ssh.stdin(std::process::Stdio::piped());
        ssh.stdout(std::process::Stdio::piped());
        ssh.stderr(std::process::Stdio::piped());
        ssh.kill_on_drop(true).spawn().unwrap()
    };

    let mut visit = start(&known, "known");
    let mut screen = visit.stdout.take().unwrap();
    let mut shown = Vec::new();
    while !shown.ends_with(GREETING.as_bytes()) {
        shown.push(within(screen.read_u8()).await.unwrap());
    }
    let found = || hub(&live.server).browser_count("lobby") == 1;
    server_ws_kit::eventually("the browser", found).await;
    let keyboard = visit.stdin.as_mut().unwrap();
    keyboard.write_all(b"hello\r").await.unwrap();
    typed(&mut worker, "hello\r").await;
    drop(visit);

    let refused = within(start(&stranger, "stranger").wait_with_output()).await;
    let refused = refused.unwrap();
    assert_eq!(refused.status.code(), Some(255));
    let said = String::from_utf8_lossy(&refused.stderr);
    assert!(said.contains("/app/ssh-keys"), "{said}");
}

// --- not in ---

#[tokio::test]
async fn nothing_but_a_known_key_logs_in() {
    let live = Live::start().await;
    let mut visitor = live.connect().await;
    let handle = &mut visitor.handle;
    let mut tried = vec![handle.authenticate_none("lobby").await.unwrap()];
    tried.push(handle.authenticate_password("lobby", "x").await.unwrap()); // pragma: allowlist secret
    for tried in tried {
        let AuthResult::Failure {
            remaining_methods, ..
        } = tried
        else {
            panic!("{tried:?}");
        };
        assert_eq!(*remaining_methods, [russh::MethodKind::PublicKey]);
    }
    let asked = handle.authenticate_keyboard_interactive_start("lobby", None);
    let asked = asked.await.unwrap();
    assert!(
        matches!(
            asked,
            client::KeyboardInteractiveAuthResponse::Failure { .. }
        ),
        "{asked:?}"
    );
    assert!(!visitor.tries(&new_key(), "lobby").await);
}

/// Signs, but not with the key it says it has.
struct Forger;

#[derive(Debug)]
struct Gone;

impl From<russh::SendError> for Gone {
    fn from(_: russh::SendError) -> Self {
        Self
    }
}

impl russh::Signer for Forger {
    type Error = Gone;

    fn auth_sign(
        &mut self,
        _: &russh::keys::agent::AgentIdentity,
        _: Option<HashAlg>,
        mut request: Vec<u8>,
    ) -> impl std::future::Future<Output = Result<Vec<u8>, Self::Error>> {
        request.extend([0, 0, 0, 83, 0, 0, 0, 11]);
        request.extend(b"ssh-ed25519");
        request.extend([0, 0, 0, 64]);
        request.extend([0; 64]);
        std::future::ready(Ok(request))
    }
}

/// Anybody can offer any public key, and hears whether it is known; nobody gets
/// in with the public half alone.
#[tokio::test]
async fn the_public_half_of_a_key_proves_nothing() {
    let live = Live::start().await;
    let key = new_key();
    live.add_key(&key, "alice", "operator").await;
    let mut visitor = live.connect().await;
    let public = key.public_key().clone();
    let mut forger = Forger;
    let tried = visitor
        .handle
        .authenticate_publickey_with("alices", public, None, &mut forger);
    assert!(!matches!(within(tried).await, Ok(AuthResult::Success)));
    assert!(within(visitor.handle.channel_open_session()).await.is_err());
}

#[tokio::test]
async fn a_signature_with_sha_1_is_no_signature() {
    let live = Live::start().await;
    let pair = russh::keys::ssh_key::private::RsaKeypair::random(&mut safe_rng(), 3072);
    let key = PrivateKey::from(pair.unwrap());
    live.add_key(&key, "alice", "operator").await;
    let mut visitor = live.connect().await;
    let sha_1 = PrivateKeyWithHashAlg::new(Arc::new(key.clone()), None);
    let tried = visitor.handle.authenticate_publickey("x", sha_1).await;
    assert_ne!(tried.unwrap(), AuthResult::Success);
    // So it was the signature that was refused.
    assert!(visitor.tries(&key, "x").await);
}

#[tokio::test]
async fn a_certificate_opens_nothing() {
    let live = Live::start().await;
    let (authority, key) = (new_key(), new_key());
    live.add_key(&authority, "alice", "operator").await;
    live.add_key(&key, "alice", "operator").await;
    let mut certificate = russh::keys::ssh_key::certificate::Builder::new_with_random_nonce(
        &mut safe_rng(),
        key.public_key(),
        0,
        u64::MAX - 1,
    )
    .unwrap();
    certificate.valid_principal("lobby").unwrap();
    let certificate = certificate.sign(&authority).unwrap();
    let mut visitor = live.connect().await;
    let key = PrivateKeyWithHashAlg::new(Arc::new(key), None);
    let tried = visitor
        .handle
        .authenticate_openssh_cert("lobby", key, certificate)
        .await;
    assert_ne!(tried.unwrap(), AuthResult::Success);
}

#[tokio::test]
async fn no_answer_is_not_a_yes_and_says_so() {
    let directory = tempfile::tempdir().unwrap();
    let keys = GatewayKeys::create(directory.path()).unwrap();
    let gone = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", gone.local_addr().unwrap());
    drop(gone);
    let host_key = keys.host_key_fingerprint();
    let (port, _stop) = open(&url, keys).await;
    let mut visitor = Visitor::connect(port, &host_key).await;
    let tried = visitor.try_key(&new_key(), "lobby").await;
    assert!(!tried.unwrap_or(false));
    assert_eq!(visitor.goodbye().await, CANNOT_ASK);
}

#[tokio::test]
async fn only_a_shell_is_to_be_had() {
    let live = Live::start().await;
    let key = new_key();
    live.add_key(&key, "alice", "operator").await;
    let visitor = live.login(&key, "x").await;
    let handle = &visitor.handle;
    for wish in ["exec", "subsystem", "x11", "env"] {
        let mut channel = handle.channel_open_session().await.unwrap();
        match wish {
            "exec" => channel.exec(true, "id").await,
            "subsystem" => channel.request_subsystem(true, "sftp").await,
            "x11" => channel.request_x11(true, false, "MIT", "00", 0).await,
            _ => channel.set_env(true, "LD_PRELOAD", "x").await,
        }
        .unwrap();
        loop {
            match within(channel.wait()).await {
                Some(ChannelMsg::Failure) => break,
                Some(ChannelMsg::WindowAdjusted { .. }) => {}
                other => panic!("{wish}: {other:?}"),
            }
        }
    }
    let tcp = handle.channel_open_direct_tcpip("127.0.0.1", 22, "127.0.0.1", 1);
    assert!(within(tcp).await.is_err());
    let unix = handle.channel_open_direct_streamlocal("/var/run/docker.sock");
    assert!(within(unix).await.is_err());
    assert!(within(handle.tcpip_forward("127.0.0.1", 0)).await.is_err());
    let unix = handle.streamlocal_forward("/tmp/x");
    assert!(within(unix).await.is_err());
    // And a shell still is, one for each channel.
    let mut shell = visitor.shell().await;
    shell.until(GREETING).await;
    shell.channel.request_shell(true).await.unwrap();
    while !matches!(
        within(shell.channel.wait()).await,
        Some(ChannelMsg::Failure)
    ) {}
}

// --- limits ---

#[tokio::test]
async fn the_seventh_key_ends_the_connection() {
    let live = Live::start().await;
    let known = new_key();
    live.add_key(&known, "alice", "operator").await;
    for (strangers, gets_in) in [(5, true), (6, false)] {
        let mut visitor = live.connect().await;
        let stranger = new_key();
        // One that is tried again is no other key.
        assert!(!visitor.tries(&stranger, "x").await);
        assert!(!visitor.tries(&stranger, "x").await);
        for _ in 1..strangers {
            assert!(!visitor.tries(&new_key(), "x").await);
        }
        let tried = visitor.try_key(&known, "x").await;
        assert_eq!(tried.unwrap_or(false), gets_in);
        if !gets_in {
            let said = visitor.goodbye().await;
            assert_eq!(said, "Too many authentication failures");
        }
    }
}

#[tokio::test]
async fn a_connection_has_so_many_shells() {
    let live = Live::start().await;
    let key = new_key();
    live.add_key(&key, "alice", "operator").await;
    let visitor = live.login(&key, "x").await;
    let mut shells = Vec::new();
    for _ in 0..10 {
        shells.push(visitor.shell().await);
    }
    assert!(within(visitor.handle.channel_open_session()).await.is_err());
    let mut first = shells.remove(0);
    first.until("leave: ").await;
    first.types("q\r").await;
    first.end().await;
    let mut again = visitor.shell().await;
    again.until("leave: ").await;
}

#[tokio::test]
async fn there_is_room_for_so_many_that_have_not_logged_in() {
    let live = Live::start().await;
    let key = new_key();
    live.add_key(&key, "alice", "operator").await;
    let visitor = live.login(&key, "x").await;
    let mut waiting = Vec::new();
    for _ in 0..10 {
        let stream = TcpStream::connect(("127.0.0.1", live.port)).await.unwrap();
        let mut stream = BufReader::new(stream);
        let mut line = String::new();
        within(stream.read_line(&mut line)).await.unwrap();
        assert!(line.starts_with("SSH-2.0-"), "{line}");
        waiting.push(stream);
    }
    let mut refused = TcpStream::connect(("127.0.0.1", live.port)).await.unwrap();
    let mut nothing = Vec::new();
    let read = within(refused.read_to_end(&mut nothing)).await;
    assert!(matches!(read, Ok(0) | Err(_)));
    // Whoever has logged in is not in the way, nor sent away.
    visitor.shell().await.until("leave: ").await;
    waiting.pop();
    within(async {
        loop {
            let stream = TcpStream::connect(("127.0.0.1", live.port)).await.unwrap();
            let mut line = String::new();
            let read = BufReader::new(stream).read_line(&mut line).await;
            if matches!(read, Ok(read) if read > 0) {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await;
}
