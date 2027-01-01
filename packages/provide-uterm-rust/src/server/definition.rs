// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! A session's definition as a request may make and change it.

use serde_json::{Map, Value};

use super::registry::{RegistryError, RegistryResult};
use crate::pycompat::str_repr;
use crate::serverconfig::{
    session_id_fault, ConfigValue, ConnectorTypes, SessionDefinition, Table, Visibility,
};

/// What a create request may set. Its creation time is the server's to say,
/// and anything else is ignored, as in the reference.
const CREATE_FIELDS: [&str; 16] = [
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
    "presence",
    "auto_transfer_idle_s",
    "keystroke_queue",
    "keystroke_replay_confirm",
];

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
    for flag in ["presence", "keystroke_replay_confirm"] {
        if payload.get(flag).is_some_and(|v| !v.is_boolean()) {
            return refused(&format!("{flag} must be a boolean"));
        }
    }
    if payload
        .get("auto_transfer_idle_s")
        .is_some_and(|v| v.as_i64().is_none_or(|n| n < 0))
    {
        return refused("auto_transfer_idle_s must be a non-negative integer");
    }
    if payload
        .get("keystroke_queue")
        .is_some_and(|v| !matches!(v.as_str(), Some("display" | "replay")))
    {
        return refused("keystroke_queue must be 'display' or 'replay'");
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
    if let Some(kind) =
        kind.filter(|kind| *kind != "external" && !known.iter().any(|known| known == kind))
    {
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
    fn collaboration_is_validated_at_creation() {
        let made = create(json!({"session_id":"team","presence":true,"auto_transfer_idle_s":0,"keystroke_queue":"replay","keystroke_replay_confirm":false})).unwrap();
        assert!(made.presence);
        assert_eq!(made.auto_transfer_idle_s, 0);
        assert_eq!(made.keystroke_queue.as_str(), "replay");
        assert!(!made.keystroke_replay_confirm);
        for (name, value, message) in [
            ("presence", json!("true"), "presence must be a boolean"),
            (
                "auto_transfer_idle_s",
                json!(-1),
                "auto_transfer_idle_s must be a non-negative integer",
            ),
            (
                "auto_transfer_idle_s",
                json!(1.5),
                "auto_transfer_idle_s must be a non-negative integer",
            ),
            (
                "keystroke_queue",
                json!("automatic"),
                "keystroke_queue must be 'display' or 'replay'",
            ),
            (
                "keystroke_replay_confirm",
                json!(null),
                "keystroke_replay_confirm must be a boolean",
            ),
        ] {
            let mut body = json!({"session_id":"team"});
            body[name] = value;
            assert_eq!(create(body).unwrap_err().to_string(), message);
        }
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
        assert_eq!(after.tags.len(), 0);
        assert_eq!(after.created_at, made.created_at);
        assert!(update_definition(&made, &payload(json!({"input_mode": "x"}))).is_err());
    }
}
