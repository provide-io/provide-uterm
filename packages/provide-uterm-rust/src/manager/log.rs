// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Structured events for the manager, over `provide-telemetry`.
//!
//! No caller passes a token, a webhook secret or an environment value here.

use std::collections::BTreeMap;

use provide_telemetry::get_logger;
use serde_json::Value;

#[derive(Clone, Copy)]
enum Level {
    Info,
    Warn,
    Error,
}

pub(super) fn info(event: &str, fields: Value) {
    emit(Level::Info, event, fields);
}

pub(super) fn warn(event: &str, fields: Value) {
    emit(Level::Warn, event, fields);
}

pub(super) fn error(event: &str, fields: Value) {
    emit(Level::Error, event, fields);
}

fn emit(level: Level, event: &str, fields: Value) {
    let fields: BTreeMap<String, Value> = match fields {
        // Agent IDs, paths and errors are local to the manager. Send only counters and flags.
        Value::Object(map) => map
            .into_iter()
            .filter(|(_, value)| value.is_number() || value.is_boolean())
            .collect(),
        _ => BTreeMap::new(),
    };
    #[cfg(test)]
    capture::record(event, &fields);
    let logger = get_logger(Some("uterm.manager"));
    match level {
        Level::Info => logger.info_fields(event, &fields),
        Level::Warn => logger.warn_fields(event, &fields),
        Level::Error => logger.error_fields(event, &fields),
    }
}

/// What the current test thread has logged.
#[cfg(test)]
pub(super) mod capture {
    use super::{BTreeMap, Value};
    use std::cell::RefCell;

    thread_local! {
        static LINES: RefCell<String> = const { RefCell::new(String::new()) };
    }

    pub(super) fn record(event: &str, fields: &BTreeMap<String, Value>) {
        LINES.with_borrow_mut(|lines| {
            lines.push_str(event);
            for (key, value) in fields {
                lines.extend([" ", key, "=", &value.to_string()]);
            }
            lines.push('\n');
        });
    }

    #[cfg(unix)]
    pub(crate) fn take() -> String {
        LINES.with_borrow_mut(std::mem::take)
    }
}
