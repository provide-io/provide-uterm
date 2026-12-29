// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! What a client may say about a graphical target.

use serde_json::{Map, Value};

use crate::graphical::{Definition, PAYLOAD_KEYS};
use crate::pycompat::strip;

/// The body of a create or update request, read but not yet judged: the
/// registry checks what the values mean.
#[derive(Debug, Clone, PartialEq)]
pub struct GraphicalTargetBody {
    /// The fields given, with defaults for the rest. Its tenant is empty.
    pub definition: Definition,
    /// Whether the client named a target.
    pub names_target: bool,
    /// Whether the client named a tenant, which is not its to choose.
    pub names_tenant: bool,
    /// The fields that no answer shows and that the client left out.
    left_out: Vec<&'static str>,
}

/// What [`Definition::public_copy`] takes off every answer.
type Hidden = (&'static str, fn(&Definition) -> &Option<String>);
const NEVER_SHOWN: [Hidden; 4] = [
    ("secret", |target| &target.secret),
    ("ca_secret_ref", |target| &target.ca_secret_ref),
    ("client_cert_secret_ref", |target| {
        &target.client_cert_secret_ref
    }),
    ("client_key_secret_ref", |target| {
        &target.client_key_secret_ref
    }),
];

impl GraphicalTargetBody {
    /// Reads a request body's JSON.
    ///
    /// # Errors
    ///
    /// What to tell the client: the body is no object, has a key no target
    /// has, or has a value of the wrong type.
    pub fn read(body: &Value) -> Result<Self, String> {
        let Some(body) = body.as_object() else {
            return Err("invalid request body".to_owned());
        };
        if body.keys().any(|key| !PAYLOAD_KEYS.contains(&key.as_str())) {
            return Err("invalid request body".to_owned());
        }
        let mut definition = Definition {
            display_name: text(body, "display_name")?.unwrap_or_default(),
            target_id: text(body, "target_id")?.unwrap_or_default(),
            ..Definition::default()
        };
        if let Some(protocol) = text(body, "protocol")?.filter(|name| !name.is_empty()) {
            definition.protocol = protocol;
        }
        definition.endpoint = text(body, "endpoint")?;
        definition.secret = text(body, "secret")?;
        definition.ca_secret_ref = text(body, "ca_secret_ref")?;
        definition.client_cert_secret_ref = text(body, "client_cert_secret_ref")?;
        definition.client_key_secret_ref = text(body, "client_key_secret_ref")?;
        definition.width = integer(body, "width", definition.width)?;
        definition.height = integer(body, "height", definition.height)?;
        // The reference overlooks a `config` that is no object.
        if let Some(Value::Object(config)) = body.get("config") {
            definition.config.clone_from(config);
        }
        Ok(Self {
            definition,
            names_target: body.contains_key("target_id"),
            names_tenant: body.contains_key("tenant_id"),
            left_out: NEVER_SHOWN
                .iter()
                .map(|(name, _)| *name)
                .filter(|name| !body.contains_key(*name))
                .collect(),
        })
    }

    /// What `current` has and an update with this body would remove without a
    /// word. Whoever sends back what they were shown leaves it out unknowingly:
    /// dropped, everybody would be locked out of the console; kept, it would go
    /// to the address in the update, which may be another.
    pub(super) fn forgotten(&self, current: &Definition) -> Vec<&'static str> {
        NEVER_SHOWN
            .iter()
            .filter(|(name, value)| self.left_out.contains(name) && value(current).is_some())
            .map(|(name, _)| *name)
            .collect()
    }
}

fn text(body: &Map<String, Value>, key: &str) -> Result<Option<String>, String> {
    match body.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(text)) => Ok(Some(text.clone())),
        Some(_) => Err(format!("{key} must be a string")),
    }
}

fn integer(body: &Map<String, Value>, key: &str, default: i64) -> Result<i64, String> {
    let digits = match body.get(key) {
        None | Some(Value::Null) => return Ok(default),
        Some(Value::Number(number)) => number.to_string(),
        Some(Value::String(text)) => strip(text).to_owned(),
        Some(_) => return Err(format!("{key} must be an integer")),
    };
    let unsigned = digits.strip_prefix(['+', '-']).unwrap_or(&digits);
    if unsigned.is_empty() || !unsigned.bytes().all(|byte| byte.is_ascii_digit()) {
        return Err(format!("{key} must be an integer"));
    }
    // One too long for an `i64` is out of range, which the registry says.
    Ok(digits.parse().unwrap_or(i64::MAX))
}
