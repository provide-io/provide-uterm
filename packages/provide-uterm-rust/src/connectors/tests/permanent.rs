// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! What is worth another try, by what the reference raises: a `ValueError`
//! and three HTTP statuses are for good, and nothing else.

use serde_json::json;
use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
use tokio::net::TcpListener;

use super::*;
use crate::connectors::peer::{BlockedKind, EgressBlocked};
use crate::connectors::{build, ConnectorError};

fn for_good(kind: &str, config: Value) -> bool {
    let config: Map<String, Value> = serde_json::from_value(config).expect("an object");
    let built = build("s", "S", kind, &config).map(drop);
    built.expect_err("refused").is_permanent()
}

#[test]
fn what_is_wrong_with_the_configuration_is_there_to_stay() {
    assert!(for_good("teletype", json!({})));
    assert!(for_good("telnet", json!({"baud": 9600})));
    assert!(for_good("websocket", json!({})));
    assert!(for_good("shell", json!({"input_mode": "x"})));
    #[cfg(unix)]
    {
        use crate::pty::{PamError, PtyError, UidMapError};
        assert!(for_good("pty", json!({})));
        let refused = |error: PtyError| ConnectorError::from(error).is_permanent();
        assert!(refused(UidMapError::NoSuchUser("x".to_owned()).into()));
        // The rest depends on the machine and on the hour.
        assert!(!refused(PamError::Authentication("no".to_owned()).into()));
        assert!(!refused(PtyError::RootRequired));
        for (kind, wanted) in [
            (std::io::ErrorKind::NotFound, true),
            (std::io::ErrorKind::PermissionDenied, true),
            (std::io::ErrorKind::WouldBlock, false),
            (std::io::ErrorKind::OutOfMemory, false),
        ] {
            let failed = PtyError::Spawn {
                command: "program".to_owned(),
                source: kind.into(),
            };
            assert_eq!(refused(failed), wanted, "{kind}");
            assert!(!refused(PtyError::Io {
                context: "bind socket",
                source: kind.into()
            }));
        }
    }
}

#[test]
fn an_address_off_limits_stays_so_but_a_name_may_get_one() {
    let (host, address) = ("h".to_owned(), "10.0.0.1".to_owned());
    let kind = BlockedKind::Internal;
    for (blocked, wanted) in [
        (EgressBlocked::Target { host, kind }, true),
        (EgressBlocked::Peer { address, kind }, true),
        (EgressBlocked::Malformed("x".to_owned()), true),
        (EgressBlocked::Unresolved("h".to_owned()), false),
    ] {
        let error = TransportError::Connect {
            target: "h".to_owned(),
            source: blocked.clone().into(),
        };
        assert_eq!(
            ConnectorError::from(error).is_permanent(),
            wanted,
            "{blocked}"
        );
    }
}

#[test]
fn what_the_other_side_did_may_be_over() {
    let timeout = Duration::from_secs(1);
    let (target, user) = ("h:22".to_owned(), "u".to_owned());
    for (error, wanted) in [
        (TransportError::ConnectTimeout { target, timeout }, false),
        // As in the reference: a refused login and a key not known are the
        // other side's, whose owner may see to them.
        (TransportError::AuthenticationFailed { user }, false),
        (TransportError::HostKeyRejected("no".to_owned()), false),
        (TransportError::Other("no".to_owned()), false),
        (std::io::Error::other("no").into(), false),
        (
            TransportError::InvalidParameter {
                name: "x",
                reason: "no".to_owned(),
            },
            true,
        ),
    ] {
        let error = ConnectorError::from(error);
        assert_eq!(error.is_permanent(), wanted, "{error}");
    }
    assert!(!ConnectorError::Busy.is_permanent());
}

/// The statuses the bridge takes for final from the hub, as the reference
/// asks the same question of both.
#[tokio::test]
async fn a_websocket_server_can_refuse_for_good() {
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
    let port = listener.local_addr().expect("an address").port();
    let config = json!({"url": format!("ws://127.0.0.1:{port}/")});
    let config = config.as_object().expect("an object");
    let connector = build("s", "S", "websocket", config).expect("built");
    for (status, wanted) in [
        (401, true),
        (403, true),
        (404, true),
        (400, false),
        (302, false),
        (429, false),
        (500, false),
        (503, false),
    ] {
        let answer = async {
            let (mut stream, _) = listener.accept().await.expect("a client");
            let _ = stream.read(&mut [0; 4096]).await.expect("a request");
            let answer = format!("HTTP/1.1 {status} No\r\ncontent-length: 0\r\n\r\n");
            stream.write_all(answer.as_bytes()).await.expect("sent");
        };
        let (started, ()) = tokio::join!(connector.start(), answer);
        let error = started.expect_err("refused");
        assert_eq!(error.is_permanent(), wanted, "{status}: {error}");
    }
    drop(listener);
    let gone = connector.start().await.expect_err("nobody listens");
    assert!(!gone.is_permanent(), "{gone}");
}
