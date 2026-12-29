// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! The checks tool input goes through, and the shape a screen comes back in.
//!
//! Port of `provide.uterm.ai.server_validators`. A refusal is a result the
//! model can read, not a protocol error, so every check answers with one.

use serde_json::{json, Map, Value};

use super::hosts::{internal_url_host, is_internal_host};
use super::policy::is_allowed_connector;
use crate::client::is_safe_segment;
use crate::pycompat::str_repr;
use crate::screen::pytext::py_split_lines;
use crate::screen::strip_ansi;

pub(super) type Object = Map<String, Value>;

const URL_SCHEMES: [&str; 6] = ["ws", "wss", "http", "https", "telnet", "ssh"];

/// `{"success": false, "error": error, field: value}`.
pub(super) fn rejection(error: &str, field: &str, value: impl Into<Value>) -> Object {
    Map::from_iter([
        ("success".to_owned(), json!(false)),
        ("error".to_owned(), json!(error)),
        (field.to_owned(), value.into()),
    ])
}

/// Refuses the first id that is not one safe path segment.
pub(super) fn check_ids(ids: &[(&str, &str)]) -> Result<(), Object> {
    match ids.iter().find(|(_, value)| !is_safe_segment(value)) {
        Some((kind, value)) => Err(rejection(
            "invalid_id",
            "detail",
            format!("invalid {kind}: {}", str_repr(value)),
        )),
        None => Ok(()),
    }
}

/// Refuses a `session_create` that names a connector, port, URL or host a
/// model may not use.
pub(super) fn check_session_create(
    connector_type: &str,
    url: Option<&str>,
    port: Option<i64>,
    host: Option<&str>,
    allow_private_hosts: bool,
) -> Result<(), Object> {
    if !is_allowed_connector(connector_type) {
        return Err(rejection(
            "invalid_connector_type",
            "connector_type",
            connector_type,
        ));
    }
    if let Some(port) = port.filter(|port| !(1..=65_535).contains(port)) {
        return Err(rejection("invalid_port", "port", port));
    }
    if let Some(url) = url {
        let (scheme, rest) = url.split_once("://").unwrap_or_default();
        let scheme = scheme.to_lowercase();
        if !URL_SCHEMES.contains(&scheme.as_str()) {
            let named = if scheme.is_empty() {
                "<missing>"
            } else {
                &scheme
            };
            return Err(rejection("invalid_url_scheme", "scheme", named));
        }
        if let Some(internal) = internal_url_host(url, rest, allow_private_hosts) {
            return Err(rejection("invalid_host", "host", internal));
        }
    }
    match host {
        Some(host) if is_internal_host(host, allow_private_hosts) => {
            Err(rejection("invalid_host", "host", host))
        }
        _ => Ok(()),
    }
}

/// The last `tail_lines` lines of `screen`, or all of it when that is unset,
/// not positive, or more than there are.
fn trim_tail(screen: &str, tail_lines: Option<i64>) -> String {
    let wanted = tail_lines
        .and_then(|n| usize::try_from(n).ok())
        .filter(|n| *n > 0);
    let Some(wanted) = wanted else {
        return screen.to_owned();
    };
    let lines = py_split_lines(screen);
    match lines.len().checked_sub(wanted) {
        Some(skip @ 1..) => lines.get(skip..).unwrap_or_default().join("\n"),
        _ => screen.to_owned(),
    }
}

/// Shapes a snapshot for a model.
///
/// `raw` keeps everything, `text` is the screen without escape sequences, and
/// anything else is that plus the layout (`cursor`, `cols`, `rows`).
pub(super) fn clean_snapshot(
    mut snapshot: Object,
    output: &str,
    tail_lines: Option<i64>,
) -> Object {
    let screen = snapshot
        .get("screen")
        .and_then(Value::as_str)
        .unwrap_or_default();
    if output == "raw" {
        let trimmed = trim_tail(screen, tail_lines);
        if trimmed != screen {
            snapshot.insert("screen".to_owned(), trimmed.into());
        }
        return snapshot;
    }
    let text = trim_tail(&strip_ansi(screen), tail_lines);
    let mut cleaned = Map::from_iter([("screen".to_owned(), text.into())]);
    if output != "text" {
        for key in ["cursor", "cols", "rows"] {
            if let Some(value) = snapshot.remove(key) {
                cleaned.insert(key.to_owned(), value);
            }
        }
    }
    cleaned
}

/// Folds a tool's answer into one object with a `success` flag. An object
/// keeps its own `success`; anything else goes under `data`.
pub(super) fn fold(success: bool, data: Value) -> Object {
    let mut folded = Map::from_iter([("success".to_owned(), json!(success))]);
    match data {
        Value::Object(fields) => folded.extend(fields),
        other => {
            folded.insert("data".to_owned(), other);
        }
    }
    folded
}
