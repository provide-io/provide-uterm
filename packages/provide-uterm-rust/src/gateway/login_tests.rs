// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! What takes too long for the tests in `tests/gateway_login.rs`.

use tokio::io::{AsyncBufReadExt as _, AsyncReadExt as _, AsyncWriteExt as _, BufReader};

use super::*;

const WAIT: Duration = Duration::from_secs(10);

/// An address where nobody answers.
async fn nowhere() -> String {
    let gone = TcpListener::bind("127.0.0.1:0").await.unwrap();
    format!("http://{}", gone.local_addr().unwrap())
}

#[tokio::test]
async fn who_does_not_log_in_is_not_waited_for() {
    let directory = tempfile::tempdir().unwrap();
    let keys = GatewayKeys::create(directory.path()).unwrap();
    let clock = Arc::new(RealClock::new());
    let server = ServerClient::new(&nowhere().await, "office", keys.signer, None, clock);
    let rules = Rules {
        login_timeout: Duration::from_millis(300),
        ..Rules::default()
    };
    let gateway = SshGateway::with_rules(server.unwrap(), keys.host_key, rules);
    let listener = gateway.listen("127.0.0.1", 0).await.unwrap();
    let address = listener.local_addr().unwrap();
    let serving =
        tokio::spawn(async move { gateway.serve(listener, std::future::pending()).await });
    // One that says nothing, and one that says what it is and then nothing.
    for hello in [&b""[..], b"SSH-2.0-x\r\n"] {
        let began = Instant::now();
        let mut stream = BufReader::new(TcpStream::connect(address).await.unwrap());
        stream.get_mut().write_all(hello).await.unwrap();
        let mut line = String::new();
        let read = tokio::time::timeout(WAIT, stream.read_line(&mut line));
        read.await.unwrap().unwrap();
        assert_eq!(line, format!("{SERVER_ID}\r\n"));
        let mut rest = Vec::new();
        let ended = tokio::time::timeout(WAIT, stream.read_to_end(&mut rest)).await;
        assert!(ended.is_ok());
        assert!(began.elapsed() >= Duration::from_millis(250));
    }
    serving.abort();
}

#[tokio::test]
async fn it_shows_its_server_and_no_key() {
    let directory = tempfile::tempdir().unwrap();
    let keys = GatewayKeys::create(directory.path()).unwrap();
    let gateway = SshGateway::new("http://localhost:9/x/", "office", keys, None).unwrap();
    assert_eq!(gateway.server_url(), "http://localhost:9/x");
    let shown = format!("{gateway:?}");
    assert_eq!(
        shown,
        r#"SshGateway { server: "http://localhost:9/x", .. }"#
    );
}
