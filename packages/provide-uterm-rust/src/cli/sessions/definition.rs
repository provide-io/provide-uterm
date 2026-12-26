// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! A session's definition: read from a request, changed by one, and turned
//! into what its connector is given.

use serde_json::{Map, Value};

use crate::pycompat::{str_repr, truthy};
use crate::server::{RegistryError, RegistryResult};
use crate::serverconfig::{
    session_id_fault, ConfigValue, ConnectorTypes, SessionDefinition, Table, Visibility,
};

/// What a create request may set. Its creation time is the server's to say,
/// and anything else is ignored, as in the reference.
const CREATE_FIELDS: [&str; 12] = [
    "session_id",
    "display_name",
    "connector_type",
    "connector_config",
    "input_mode",
    "auto_start",
    "tags",
    "recording_enabled",
    "owner",
    "tenant_id",
    "visibility",
    "ephemeral",
];

const BLOCK_PRIVATE: &str = "block_private_connector_targets";

/// What an update may change, never the tenant. Who may change the owner is the
/// routes' to decide.
const MUTABLE_FIELDS: [&str; 8] = [
    "display_name",
    "input_mode",
    "visibility",
    "auto_start",
    "tags",
    "recording_enabled",
    "connector_config",
    "owner",
];

/// The fields that take one of a few words, and which.
const WORDS: [(&str, &[&str], &str); 2] = [
    ("input_mode", &["open", "hijack"], "'open' or 'hijack'"),
    (
        "visibility",
        &["public", "operator", "private"],
        "'public', 'operator', or 'private'",
    ),
];

/// The connectors that dial a remote host.
const REMOTE: [&str; 3] = ["ssh", "telnet", "websocket"];

fn read(table: Table) -> RegistryResult<SessionDefinition> {
    SessionDefinition::from_value(&ConfigValue::Table(table), &ConnectorTypes::default())
        .map_err(|error| RegistryError::Invalid(error.message()))
}

fn picked(payload: &Map<String, Value>, fields: &[&str]) -> Table {
    payload
        .iter()
        .filter(|(key, _)| fields.contains(&key.as_str()))
        .map(|(key, value)| (key.clone(), ConfigValue::from(value)))
        .collect()
}

/// Which field of a request has a type no session can hold, if any. `null` is
/// none of them.
fn unusable_field(payload: &Map<String, Value>) -> Result<(), RegistryError> {
    let refused = |message: &str| Err(RegistryError::Invalid(message.to_owned()));
    if payload
        .get("connector_config")
        .is_some_and(|config| !config.is_object())
    {
        return refused("connector_config must be an object");
    }
    let is_list = |tags: &Value| {
        let tags = tags.as_array();
        tags.is_some_and(|tags| tags.iter().all(Value::is_string))
    };
    if payload.get("tags").is_some_and(|tags| !is_list(tags)) {
        return refused("tags must be a list of strings");
    }
    for (field, _, values) in WORDS {
        if payload.get(field).is_some_and(|value| !value.is_string()) {
            return refused(&format!("{field} must be {values}"));
        }
    }
    Ok(())
}

/// The definition a create request describes. Unlike a configured session it
/// starts only if it says so, and is seen by `visibility` unless it says
/// otherwise. `known` are the connector types there are.
///
/// # Errors
///
/// [`RegistryError::Invalid`], saying which field is wrong.
pub fn create_definition(
    payload: &Map<String, Value>,
    visibility: Visibility,
    known: &[String],
) -> RegistryResult<SessionDefinition> {
    let mut table = picked(payload, &CREATE_FIELDS);
    // Null is the same as not given, for the fields that may be null.
    table.retain(|_, value| !matches!(value, ConfigValue::Null));
    if !table.contains_key("session_id") {
        return Err(RegistryError::Invalid("session_id is required".to_owned()));
    }
    // A configuration may have blanks around it, a request may not.
    let id = payload.get("session_id").and_then(Value::as_str);
    if let Some(fault) = id.and_then(session_id_fault) {
        return Err(RegistryError::Invalid(fault));
    }
    let kind = payload.get("connector_type").and_then(Value::as_str);
    if let Some(kind) = kind.filter(|kind| !known.iter().any(|known| known == kind)) {
        return Err(RegistryError::Invalid(format!(
            "connector_type must be one of [{}], got: {}",
            known
                .iter()
                .map(|known| str_repr(known))
                .collect::<Vec<_>>()
                .join(", "),
            str_repr(kind)
        )));
    }
    unusable_field(payload)?;
    for (field, words, values) in WORDS {
        let word = payload.get(field).and_then(Value::as_str);
        if let Some(word) = word.filter(|word| !words.contains(word)) {
            let word = str_repr(word);
            return Err(RegistryError::Invalid(format!(
                "{field} must be {values}, got: {word}"
            )));
        }
    }
    let auto_start = table.entry("auto_start".to_owned());
    auto_start.or_insert(ConfigValue::Bool(false));
    let shown = table.entry("visibility".to_owned());
    shown.or_insert_with(|| ConfigValue::Str(visibility.as_str().to_owned()));
    read(table)
}

/// What `changes` make of `current`; `None` if they change nothing that may be
/// changed.
///
/// # Errors
///
/// [`RegistryError::Invalid`], saying which field is wrong.
pub fn update_definition(
    current: &SessionDefinition,
    changes: &Map<String, Value>,
) -> RegistryResult<Option<SessionDefinition>> {
    unusable_field(changes)?;
    let changes = picked(changes, &MUTABLE_FIELDS);
    if changes.is_empty() {
        return Ok(None);
    }
    let ConfigValue::Table(mut table) = current.to_value() else {
        return Err(RegistryError::Internal(
            "a definition is a table".to_owned(),
        ));
    };
    table.extend(changes);
    read(table).map(Some)
}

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

    fn known() -> Vec<String> {
        crate::connectors::registered_types()
    }

    #[allow(clippy::needless_pass_by_value)] // reads better at every call.
    fn payload(value: Value) -> Map<String, Value> {
        value.as_object().cloned().expect("an object")
    }

    fn create(value: Value) -> RegistryResult<SessionDefinition> {
        create_definition(&payload(value), Visibility::Public, &known())
    }

    #[test]
    fn a_request_gets_the_defaults_of_a_request() {
        let made = create(json!({"session_id": "a"})).expect("valid");
        assert_eq!(
            (made.display_name.as_str(), made.connector_type.as_str()),
            ("a", "shell")
        );
        assert!(!made.auto_start, "only a configured session starts itself");
        assert_eq!(made.visibility, Visibility::Public);
        let private = create_definition(
            &payload(json!({"session_id": "a"})),
            Visibility::Private,
            &known(),
        );
        assert_eq!(private.expect("valid").visibility, Visibility::Private);
    }

    /// Go drops all but the first five of these.
    #[test]
    fn a_request_keeps_everything_it_may_set() {
        let made = create(json!({
            "session_id": "a", "display_name": "A", "input_mode": "hijack", "owner": "alice",
            "visibility": "operator", "tags": ["x", "y"], "auto_start": true, "ephemeral": true,
            "recording_enabled": true, "connector_config": {"cols": 90},
            "created_at": "1999-01-01T00:00:00Z", "surprise": 1,
        }))
        .expect("valid");
        assert_eq!(made.owner.as_deref(), Some("alice"));
        assert_eq!(made.tags, ["x", "y"]);
        assert!(made.auto_start && made.ephemeral);
        assert_eq!(made.recording_enabled, Some(true));
        assert_eq!(
            Value::Object(made.connector_config.0.clone()),
            json!({"cols": 90})
        );
        assert!(made.created_at > "2020-01-01T00:00:00Z".parse().expect("a time"));
    }

    #[test]
    fn a_request_that_is_no_definition_is_refused() {
        let long = "x".repeat(201);
        for refused in [
            json!({}),
            json!({"session_id": null}),
            json!({"session_id": ""}),
            json!({"session_id": "a/b"}),
            json!({"session_id": "a b"}),
            json!({"session_id": long}),
            json!({"session_id": 7}),
            json!({"session_id": "a", "connector_type": "carrier-pigeon"}),
            json!({"session_id": "a", "input_mode": "shared"}),
            json!({"session_id": "a", "visibility": "everyone"}),
            json!({"session_id": "a", "tags": "x"}),
            json!({"session_id": "a", "connector_config": []}),
        ] {
            let error = create(refused.clone()).expect_err("refused");
            assert!(matches!(error, RegistryError::Invalid(_)), "{refused}");
        }
    }

    #[test]
    fn an_update_changes_only_what_may_change() {
        let made = create(json!({"session_id": "a", "tags": ["x"]})).expect("valid");
        let ignored = payload(json!({"session_id": "b", "connector_type": "ssh", "ephemeral": 1}));
        assert_eq!(update_definition(&made, &ignored), Ok(None));
        let changes = payload(json!({"display_name": "B", "session_id": "b", "tags": []}));
        let after = update_definition(&made, &changes)
            .expect("valid")
            .expect("a change");
        assert_eq!(
            (after.session_id.as_str(), after.display_name.as_str()),
            ("a", "B")
        );
        assert!(after.tags.is_empty());
        assert_eq!(after.created_at, made.created_at);
        assert!(update_definition(&made, &payload(json!({"input_mode": "x"}))).is_err());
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
            }))
            .expect("valid");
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
        }))
        .expect("valid");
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
