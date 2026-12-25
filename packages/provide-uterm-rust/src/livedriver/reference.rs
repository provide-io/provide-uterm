// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! References to what an earlier step has recorded: `${step.path}`.
//!
//! One step id, one dotted path, and nothing else in the field: `a${x.y}b` is
//! text and is sent as it is.

use std::collections::HashMap;
use std::sync::LazyLock;

use regex::Regex;
use serde_json::Value;

use super::result::StepFields;
use super::scenario::Step;

/// What the steps so far have recorded.
pub(super) type Seen = HashMap<String, StepFields>;

static REFERENCE: LazyLock<Option<Regex>> =
    LazyLock::new(|| Regex::new(r"\A\$\{([a-z0-9_]+)\.([A-Za-z0-9_.]+)\}\z").ok());

/// The value `text` refers to, or `None` when it is not a reference.
fn look_up(text: &str, seen: &Seen) -> Result<Option<Value>, String> {
    let parts = REFERENCE.as_ref().and_then(|regex| regex.captures(text));
    let Some((_, [step, path])) = parts.map(|parts| parts.extract()) else {
        return Ok(None);
    };
    let fields = seen
        .get(step)
        .ok_or_else(|| format!("reference {text} names step {step:?}, which has not run"))?;
    let mut segments = path.split('.');
    let field = segments.next().and_then(|name| fields.field(name));
    let value = field.and_then(|field| {
        segments.try_fold(field, |node, segment| match node {
            Value::Object(mut map) => map.shift_remove(segment),
            Value::Array(mut items) => {
                let index: usize = segment.parse().ok()?;
                (index < items.len()).then(|| items.swap_remove(index))
            }
            _ => None,
        })
    });
    // What was recorded as null is there, and is null.
    let value = value.ok_or_else(|| format!("reference {text} is not there"))?;
    Ok(Some(value))
}

/// Puts the values its references stand for into `step`. Called once a step,
/// however often that is repeated: a reference cannot name a repeated one, so
/// nothing it reads changes in between.
///
/// # Errors
///
/// When a reference leads nowhere. That is a mistake in the scenario and
/// nothing a server did, so it ends the run and is not an observation.
pub(super) fn resolve(step: &mut Step, seen: &Seen) -> Result<(), String> {
    let Step {
        id: _,
        action: _,
        auth,
        path,
        session_id,
        worker_id,
        hijack_id,
        owner,
        lease_s: _,
        keys,
        input_mode,
        limit: _,
        body,
        repeat: _,
    } = step;
    for field in [
        auth, path, session_id, worker_id, hijack_id, owner, keys, input_mode,
    ] {
        let Some(text) = field else { continue };
        *text = match look_up(text, seen)? {
            None => continue,
            Some(Value::String(value)) => value,
            // An id that came as a number is still sent as its digits.
            Some(value) => value.to_string(),
        };
    }
    // As JSON, so that a step can send back an object it was given.
    if let Some(Value::String(text)) = body {
        if let Some(value) = look_up(text, seen)? {
            *body = Some(value);
        }
    }
    Ok(())
}
