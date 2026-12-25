// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! The registry of a process's embedded sessions.

use std::any::Any;
use std::collections::{BTreeMap, HashMap};
use std::fmt;
use std::sync::{Arc, Mutex};

use super::types::validate_id;
use super::{
    lock, ByteInterceptor, DefaultTelnetPolicy, EmbedError, PassThrough, Session, SessionLimits,
    TelnetPolicy,
};

/// The most sessions a hub holds.
pub const MAX_SESSIONS: usize = 4096;

/// How a session is set up.
#[derive(Clone)]
pub struct SessionOptions {
    /// Its id; none has the hub pick a free one.
    pub session_id: Option<String>,
    /// What sees every unit.
    pub interceptor: Arc<dyn ByteInterceptor>,
    /// The telnet policy the host's pipes and interceptor share.
    pub telnet_policy: Arc<dyn TelnetPolicy>,
    /// Anything the host wants to reach from the session.
    pub services: HashMap<String, Arc<dyn Any + Send + Sync>>,
    /// Bounds on what it holds.
    pub limits: SessionLimits,
}

impl Default for SessionOptions {
    fn default() -> Self {
        Self {
            session_id: None,
            interceptor: Arc::new(PassThrough),
            telnet_policy: Arc::new(DefaultTelnetPolicy::default()),
            services: HashMap::new(),
            limits: SessionLimits::default(),
        }
    }
}

impl fmt::Debug for SessionOptions {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SessionOptions")
            .field("session_id", &self.session_id)
            .field("limits", &self.limits)
            .finish_non_exhaustive()
    }
}

/// Creates sessions and finds them by id.
#[derive(Debug, Default)]
pub struct Hub {
    registry: Mutex<Registry>,
}

#[derive(Debug, Default)]
struct Registry {
    sessions: BTreeMap<String, Session>,
    last: u64,
}

impl Registry {
    fn free_id(&mut self) -> String {
        loop {
            self.last = self.last.wrapping_add(1);
            let id = format!("embed-{:x}", self.last);
            if !self.sessions.contains_key(&id) {
                return id;
            }
        }
    }
}

impl Hub {
    /// A hub without sessions.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Creates a session, not yet connected to anything.
    ///
    /// # Errors
    /// An invalid option, an id that is taken, or [`MAX_SESSIONS`] sessions.
    pub fn create_session(&self, options: SessionOptions) -> Result<Session, EmbedError> {
        options.limits.validate()?;
        if let Some(id) = &options.session_id {
            validate_id("session_id", id)?;
        }
        let mut registry = lock(&self.registry);
        if registry.sessions.len() >= MAX_SESSIONS {
            return Err(EmbedError::LimitReached {
                what: "sessions",
                limit: MAX_SESSIONS,
            });
        }
        let id = match &options.session_id {
            Some(id) if registry.sessions.contains_key(id) => {
                return Err(EmbedError::SessionExists(id.clone()));
            }
            Some(id) => id.clone(),
            None => registry.free_id(),
        };
        let session = Session::new(id.clone(), options);
        registry.sessions.insert(id, session.clone());
        Ok(session)
    }

    /// The session of that id.
    #[must_use]
    pub fn session(&self, id: &str) -> Option<Session> {
        lock(&self.registry).sessions.get(id).cloned()
    }

    /// Forgets a session and returns it. It is not closed.
    pub fn remove_session(&self, id: &str) -> Option<Session> {
        lock(&self.registry).sessions.remove(id)
    }

    /// The ids of all sessions, sorted.
    #[must_use]
    pub fn session_ids(&self) -> Vec<String> {
        lock(&self.registry).sessions.keys().cloned().collect()
    }
}
