// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Connectors by type name.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Arc, PoisonError, RwLock};

use serde_json::{Map, Value};

use super::{remote, Connector, ConnectorError};
use crate::shell::Web;

type Built = Result<Box<dyn Connector>, ConnectorError>;

/// Makes a connector from a session id, a display name and a
/// `connector_config`.
pub type Factory = Arc<dyn Fn(&str, &str, &Map<String, Value>) -> Built + Send + Sync>;

static CUSTOM: RwLock<BTreeMap<String, Factory>> = RwLock::new(BTreeMap::new());

#[cfg(unix)]
const BUILTIN: [&str; 7] = [
    "pty",
    "pty_capture",
    "shell",
    "ssh",
    "telnet",
    "ushell",
    "websocket",
];
#[cfg(not(unix))]
const BUILTIN: [&str; 5] = ["shell", "ssh", "telnet", "ushell", "websocket"];

/// Has [`build`] make connectors of type `name` with `factory`, in place of
/// any it knew.
pub fn register(name: impl Into<String>, factory: Factory) {
    CUSTOM
        .write()
        .unwrap_or_else(PoisonError::into_inner)
        .insert(name.into(), factory);
}

/// Makes a connector of type `connector_type`. Nothing is opened until it is
/// started. The commands of a `ushell` go to any address: a server that keeps them
/// to the internet makes its own.
///
/// # Errors
///
/// [`ConnectorError::UnknownType`], or a configuration that cannot be used.
pub fn build(
    session_id: &str,
    display_name: &str,
    connector_type: &str,
    config: &Map<String, Value>,
) -> Built {
    let custom = CUSTOM
        .read()
        .unwrap_or_else(PoisonError::into_inner)
        .get(connector_type)
        .cloned();
    if let Some(factory) = custom {
        return factory(session_id, display_name, config);
    }
    Ok(match connector_type {
        "telnet" => Box::new(remote::telnet(session_id, config)?),
        "ssh" => Box::new(remote::ssh(session_id, config)?),
        "websocket" => Box::new(remote::websocket(session_id, config)?),
        "shell" => Box::new(super::shell::shell(session_id, display_name, config)?),
        "ushell" => Box::new(super::ushell(
            session_id,
            display_name,
            Web::default(),
            config,
        )?),
        #[cfg(unix)]
        "pty" => Box::new(super::pty::pty(session_id, display_name, config)?),
        #[cfg(unix)]
        "pty_capture" => Box::new(super::capture::capture(session_id, display_name, config)?),
        other => return Err(ConnectorError::UnknownType(other.to_owned())),
    })
}

/// The type names [`build`] knows, sorted.
#[must_use]
pub fn registered_types() -> Vec<String> {
    let custom = CUSTOM.read().unwrap_or_else(PoisonError::into_inner);
    let builtin = BUILTIN.iter().map(|name| (*name).to_owned());
    let names: BTreeSet<String> = custom.keys().cloned().chain(builtin).collect();
    names.into_iter().collect()
}
