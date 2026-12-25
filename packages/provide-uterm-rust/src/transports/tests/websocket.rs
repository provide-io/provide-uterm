// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

use super::*;

#[test]
fn the_callers_headers_reach_the_handshake() {
    let options = WsOptions {
        origin: Some("https://app.example.org".to_owned()),
        headers: vec![
            ("Origin".to_owned(), "https://other".to_owned()),
            ("X-A".to_owned(), "1".to_owned()),
            ("x-a".to_owned(), "2".to_owned()),
        ],
        ..WsOptions::default()
    };
    let request = handshake_request("wss://h:1/ws", &options).unwrap();
    let all = |name: &str| -> Vec<_> {
        let values = request.headers().get_all(name).iter();
        values.map(|v| v.to_str().unwrap().to_owned()).collect()
    };
    assert_eq!(all("origin"), ["https://app.example.org"]);
    assert_eq!(all("x-a"), ["1", "2"]);
    assert_eq!(all("host"), ["h:1"]);
}

#[test]
fn stream_errors_are_classified() {
    use tokio_tungstenite::tungstenite::error::CapacityError;
    let too_long = CapacityError::MessageTooLong {
        size: 2,
        max_size: 1,
    };
    assert!(matches!(
        stop_from_error(too_long.into()),
        Stop::Violation(CLOSE_TOO_BIG, _)
    ));
    assert!(matches!(
        stop_from_error(ProtocolError::NonZeroReservedBits.into()),
        Stop::Violation(CLOSE_PROTOCOL_ERROR, _)
    ));
    for gone in [
        WsError::ConnectionClosed,
        ProtocolError::ResetWithoutClosingHandshake.into(),
    ] {
        assert!(matches!(stop_from_error(gone), Stop::Lost(d) if d == NO_CLOSE_FRAMES));
    }
    let io = WsError::Io(std::io::ErrorKind::TimedOut.into());
    assert!(matches!(stop_from_error(io), Stop::Lost(d) if d.contains("timed out")));
}
