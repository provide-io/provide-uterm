// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! What a server says when it does not open a WebSocket.

use serde_json::Value;
use tokio_tungstenite::tungstenite::http::Response;

use crate::pycompat::loads;
use crate::serverauth::ssh_key_text::without_controls;

/// What the server answered instead of opening a connection: its reason, fit
/// to be shown, or the status alone.
pub(crate) fn why_refused(answer: &Response<Option<Vec<u8>>>) -> String {
    let body = answer.body().as_deref().unwrap_or_default();
    let body = std::str::from_utf8(body).ok();
    let body = body.and_then(|body| loads(body).ok());
    let detail = body.as_ref().and_then(|body| body.get("detail"));
    let said = without_controls(detail.and_then(Value::as_str).unwrap_or_default());
    match said.trim() {
        "" => format!("HTTP {}", answer.status().as_u16()),
        said => said.to_owned(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_reason_of_the_server_is_shown_without_controls() {
        for (body, why) in [
            (
                Some(&br#"{"detail": "authentication\u001b[2J required"}"#[..]),
                "authentication[2J required",
            ),
            (Some(br#"{"detail": " no \n"}"#), "no"),
            (Some(br#"{"detail": 5}"#), "HTTP 401"),
            (Some(br#"{"detail": ""}"#), "HTTP 401"),
            (Some(br#"{"detail": "\u0007"}"#), "HTTP 401"),
            (Some(b"[]"), "HTTP 401"),
            (Some(b"\xff not for us"), "HTTP 401"),
            (Some(b""), "HTTP 401"),
            (None, "HTTP 401"),
        ] {
            let answer = Response::builder().status(401);
            let answer = answer.body(body.map(<[u8]>::to_vec)).unwrap();
            assert_eq!(why_refused(&answer), why, "{body:?}");
        }
    }
}
