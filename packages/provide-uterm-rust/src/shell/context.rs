// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! What a dispatcher is given to work with, and what it gives back.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use async_trait::async_trait;
use serde_json::{Map, Value};

use crate::session::BoxError;

/// The Cloudflare KV binding behind the `kv` command
/// (`env.SESSION_REGISTRY`).
#[async_trait]
pub trait KvStore: Send + Sync {
    /// The names of the keys with a prefix.
    async fn list(&self, prefix: &str) -> Result<Vec<String>, BoxError>;
    /// The value at a key, if there is one.
    async fn get(&self, key: &str) -> Result<Option<String>, BoxError>;
    /// Writes a value.
    async fn put(&self, key: &str, value: &str) -> Result<(), BoxError>;
    /// Removes a key.
    async fn delete(&self, key: &str) -> Result<(), BoxError>;
}

/// Ends sessions for good, behind `sessions kill`.
#[async_trait]
pub trait SessionEnder: Send + Sync {
    /// Ends a session, and says whether there was one.
    async fn end(&self, session_id: &str) -> Result<bool, BoxError>;
}

/// The Durable Object storage behind the `storage` command.
#[async_trait]
pub trait Storage: Send + Sync {
    /// The names of the keys.
    async fn list(&self) -> Result<Vec<String>, BoxError>;
    /// The value at a key, if there is one.
    async fn get(&self, key: &str) -> Result<Option<String>, BoxError>;
}

/// The Cloudflare `env` object.
pub trait Env: Send + Sync {
    /// The KV registry, if bound.
    fn registry(&self) -> Option<Arc<dyn KvStore>>;
    /// The names of the bindings, each with the name of its type.
    fn attrs(&self) -> BTreeMap<String, String>;
}

/// Lists the sessions in the KV registry.
#[async_trait]
pub trait SessionLister: Send + Sync {
    /// The registry entries. A field one lacks is shown as `?`.
    async fn list(&self) -> Result<Vec<Map<String, Value>>, BoxError>;
}

/// The context commands run in. A binding that is `None` is not available,
/// and the commands that need it say so.
#[derive(Clone, Default)]
pub struct ShellContext {
    /// Other named entries. The `env` command lists their names.
    pub values: BTreeMap<String, Value>,
    /// The Cloudflare `env` object.
    pub env: Option<Arc<dyn Env>>,
    /// The Durable Object storage.
    pub storage: Option<Arc<dyn Storage>>,
    /// The session lister.
    pub list_kv_sessions: Option<Arc<dyn SessionLister>>,
    /// What ends a session.
    pub end_session: Option<Arc<dyn SessionEnder>>,
}

impl ShellContext {
    /// The names of all entries, sorted.
    pub(super) fn names(&self) -> BTreeSet<&str> {
        let bindings = [
            ("env", self.env.is_some()),
            ("storage", self.storage.is_some()),
            ("list_kv_sessions", self.list_kv_sessions.is_some()),
            ("end_session", self.end_session.is_some()),
        ];
        let bound = bindings.into_iter().filter(|(_, bound)| *bound);
        let values = self.values.keys().map(String::as_str);
        bound.map(|(name, _)| name).chain(values).collect()
    }
}

/// Output a caller plays back frame by frame.
#[derive(Clone, Debug, PartialEq)]
pub struct AnimatedResult {
    /// The frames.
    pub frames: Vec<String>,
    /// Frames per second. Not positive means ten.
    pub fps: f64,
    /// Whether to start over after the last frame.
    pub looped: bool,
}

/// The output of a command.
#[derive(Clone, Debug, PartialEq)]
pub enum CommandOutput {
    /// Text to write as it is.
    Text(Vec<String>),
    /// An animation.
    Animated(AnimatedResult),
}

impl CommandOutput {
    /// Text followed by the prompt.
    pub(super) fn text(text: &str) -> Self {
        Self::Text(vec![format!("{text}{}", super::PROMPT)])
    }
}
