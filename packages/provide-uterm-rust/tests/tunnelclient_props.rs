// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Properties of the tunnel codec and of what parses peer input.

use proptest::prelude::*;
use provide_uterm::tunnelclient::*;
use serde_json::{Map, Value};

proptest! {
    #[test]
    fn frames_round_trip(channel: u8, flags: u8, payload in proptest::collection::vec(any::<u8>(), 0..256)) {
        let wire = encode_frame(channel, &payload, flags);
        prop_assert_eq!(wire.len(), payload.len() + 2);
        let frame = decode_frame(&wire).map_err(|e| TestCaseError::fail(e.to_string()))?;
        prop_assert_eq!(frame, Frame { channel, flags, payload });
    }

    #[test]
    fn decoding_never_panics_and_only_short_input_fails(data in proptest::collection::vec(any::<u8>(), 0..64)) {
        prop_assert_eq!(decode_frame(&data).is_ok(), data.len() >= 2);
        let _ = decode_control(&data);
        let _ = decode_action_message(false, &data);
        let _ = decode_action_message(true, &data);
    }

    #[test]
    fn control_messages_round_trip(kind in "\\PC{0,16}", extra in "\\PC{0,16}", n: i64) {
        let mut msg = Map::new();
        msg.insert("type".to_owned(), kind.into());
        msg.insert(extra, n.into());
        let wire = encode_control(&msg).map_err(|e| TestCaseError::fail(e.to_string()))?;
        let payload = wire.get(2..).unwrap_or_default();
        prop_assert!(payload.is_ascii());
        prop_assert_eq!(decode_control(payload).ok(), Some(msg));
    }

    #[test]
    fn denylisted_headers_never_survive(
        names in proptest::collection::vec("(?i)(host|cookie|authorization|x-real-ip|content-length|x-ok|accept)", 0..8),
    ) {
        let raw: Vec<(String, String)> = names.iter().map(|n| (n.clone(), "v".to_owned())).collect();
        let (cleaned, dropped) = sanitize_headers(raw);
        for name in cleaned.keys() {
            prop_assert!(!DENYLISTED_HEADERS.contains(&name.to_lowercase().as_str()));
        }
        for name in &dropped {
            prop_assert!(DENYLISTED_HEADERS.contains(&name.to_lowercase().as_str()));
        }
        let mut sorted = dropped.clone();
        sorted.sort();
        prop_assert_eq!(sorted, dropped);
    }

    #[test]
    fn action_messages_never_panic(
        action in "\\PC{0,8}",
        body in "\\PC{0,32}",
        header in "\\PC{0,8}",
        number: f64,
    ) {
        let msg = serde_json::json!({
            "action": if number > 0.0 { "modify".to_owned() } else { action },
            "body_b64": body,
            "headers": {header: [number, null, {"k": true}]},
        });
        let decision = parse_action_message(msg.as_object().unwrap_or(&Map::new()));
        prop_assert!(decision.action == Action::Modify || decision.body.is_none());
    }

    #[test]
    fn log_lines_carry_no_control_characters(method in any::<String>(), url in any::<String>(), size: u32) {
        let size = usize::try_from(size).unwrap_or(0);
        let line = format_log_line(&method, &url, Some(500), Some(1.5), size);
        prop_assert!(!line.chars().any(char::is_control));
    }

    #[test]
    fn bodies_are_inlined_only_within_the_limit(len in 0usize..(BODY_MAX_BYTES + 3), content_type in "\\PC{0,24}") {
        let body = vec![0u8; len];
        let fields = encode_body(&body, &content_type);
        prop_assert_eq!(fields.get("body_size").and_then(Value::as_u64), u64::try_from(len).ok());
        prop_assert_eq!(fields.len(), if len == 0 { 1 } else { 2 });
        prop_assert!(len <= BODY_MAX_BYTES || !fields.contains_key("body_b64"));
    }

    #[test]
    fn gate_timeouts_are_bounded(timeout in any::<f64>(), action in "\\PC{0,8}") {
        let gate = InterceptGate::new(timeout, &action);
        prop_assert!((1.0..=86_400.0).contains(&gate.timeout_s()));
        prop_assert!(gate.timeout_action() != Action::Modify);
    }
}
