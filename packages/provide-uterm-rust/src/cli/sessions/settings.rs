// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! What a session's connector is given.

use serde_json::{Map, Value};

use crate::pycompat::truthy;
use crate::serverconfig::SessionDefinition;

const BLOCK_PRIVATE: &str = "block_private_connector_targets";

/// The connectors that dial a remote host.
const REMOTE: [&str; 3] = ["ssh", "telnet", "websocket"];

/// What the server decides about every connector, whatever its session says.
#[derive(Debug, Clone, Copy)]
pub(super) struct ConnectorRules {
    /// `security.block_private_connector_targets`.
    pub(super) block_private: bool,
    /// `pam.capture_socket_mode`: who may connect to a socket this server
    /// binds.
    pub(super) capture_socket_mode: u32,
}

/// The settings a session's connector is built from: the stored ones, its
/// input mode, and the server's own rules over both.
pub(super) fn connector_settings(
    definition: &SessionDefinition,
    rules: ConnectorRules,
) -> Map<String, Value> {
    let mut settings = definition.connector_config.0.clone();
    let mode = definition.input_mode.as_str();
    settings.insert("input_mode".to_owned(), mode.into());
    let kind = definition.connector_type.as_str();
    if REMOTE.contains(&kind) {
        // A session may ask for the block; it cannot lift the server's.
        let own = settings.get(BLOCK_PRIVATE).is_some_and(truthy);
        let block = Value::from(rules.block_private || own);
        settings.insert(BLOCK_PRIVATE.to_owned(), block);
    }
    if kind == "pty_capture" {
        let mode = Value::from(rules.capture_socket_mode);
        settings.insert("socket_mode".to_owned(), mode);
    }
    settings
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;
    use crate::connectors::registered_types;
    use crate::server::create_definition;
    use crate::serverconfig::Visibility;

    #[allow(clippy::needless_pass_by_value)] // reads better at every call.
    fn payload(value: Value) -> Map<String, Value> {
        value.as_object().cloned().expect("an object")
    }

    fn create(value: Value) -> SessionDefinition {
        let made = create_definition(&payload(value), Visibility::Public, &registered_types());
        made.expect("valid")
    }

    /// The reference's corpus: a session may ask for the block, not lift it.
    #[test]
    fn a_session_can_only_be_stricter_than_the_server() {
        let corpus = concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../provide-uterm-ts/testdata/security_connectors_golden.json"
        );
        let corpus = std::fs::read_to_string(corpus).expect("the corpus");
        let corpus: Value = serde_json::from_str(&corpus).expect("JSON");
        let cases = corpus["session_private_block"].as_array().expect("cases");
        assert_eq!(cases.len(), 18);
        for case in cases {
            let mut config = Map::new();
            if !case["session"].is_null() {
                let own = case["session"].clone();
                config.insert("block_private_connector_targets".to_owned(), own);
            }
            let made = create(json!({
                "session_id": "a", "connector_config": config,
                "connector_type": case["connector_type"],
            }));
            let rules = ConnectorRules {
                block_private: case["server"] == true,
                capture_socket_mode: 0o600,
            };
            let given = connector_settings(&made, rules);
            let block = &given["block_private_connector_targets"];
            assert_eq!(*block, case["effective"], "{case}");
        }
    }

    #[test]
    fn the_servers_rules_win_over_the_sessions() {
        let rules = ConnectorRules {
            block_private: true,
            capture_socket_mode: 0o600,
        };
        let made = create(json!({
            "session_id": "a", "connector_type": "telnet", "input_mode": "hijack",
            "connector_config": {
                "host": "h", "block_private_connector_targets": false, "input_mode": "open",
            },
        }));
        assert_eq!(
            Value::Object(connector_settings(&made, rules)),
            json!({
                "host": "h", "block_private_connector_targets": true, "input_mode": "hijack",
            })
        );
        let mut capture = made.clone();
        capture.connector_type = "pty_capture".to_owned();
        capture.connector_config.0 = payload(json!({"socket_mode": 0o666}));
        assert_eq!(
            Value::Object(connector_settings(&capture, rules)),
            json!({"socket_mode": 0o600, "input_mode": "hijack"})
        );
    }
}
