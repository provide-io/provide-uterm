// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! The PAM lifecycle, in sshd's order: authenticate, account check, open
//! session, environment, (spawn), close session. Reference `pam.py`.

use std::collections::BTreeMap;
use std::fmt;
use std::sync::Arc;

use thiserror::Error;

use super::{validate_service_name, validate_username, ValidationError};

/// The PAM service the connector logs in through.
pub const DEFAULT_PAM_SERVICE: &str = "provide-uterm";

/// A PAM lifecycle failure.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum PamError {
    /// No PAM implementation is installed; every login is refused.
    #[error("libpam not available on this system")]
    Unavailable,
    /// A later step was attempted before authentication succeeded.
    #[error("authenticate() must be called first")]
    NotAuthenticated,
    /// The credentials were refused.
    #[error("authentication failed: {0}")]
    Authentication(String),
    /// The account may not log in now.
    #[error("pam_acct_mgmt failed: {0}")]
    Account(String),
    /// The session could not be opened.
    #[error("pam_open_session failed: {0}")]
    OpenSession(String),
    /// A name or password that must not reach libpam.
    #[error(transparent)]
    Validation(#[from] ValidationError),
}

/// A PAM implementation. Installing one is the only way to make a login
/// succeed: the default, [`StubPamBackend`], fails closed.
pub trait PamBackend: Send + Sync {
    /// Starts a transaction and authenticates. May block; it is called off
    /// the async runtime. Must not log or retain `password`.
    ///
    /// # Errors
    ///
    /// When the credentials are refused or PAM is unavailable.
    fn authenticate(
        &self,
        service: &str,
        username: &str,
        password: &str,
    ) -> Result<Box<dyn PamHandle>, PamError>;
}

/// An authenticated transaction. Dropping it must end the transaction
/// (`pam_end`), including after a failed account check.
pub trait PamHandle: Send {
    /// `pam_acct_mgmt`: expiry and access restrictions.
    ///
    /// # Errors
    ///
    /// PAM's reason for refusing the account.
    fn acct_mgmt(&mut self) -> Result<(), String>;
    /// `pam_open_session`, returning the PAM environment.
    ///
    /// # Errors
    ///
    /// PAM's reason for not opening the session.
    fn open_session(&mut self) -> Result<BTreeMap<String, String>, String>;
    /// `pam_close_session`.
    fn close_session(&mut self);
}

/// The default backend: no libpam binding, so nobody can log in.
#[derive(Debug, Clone, Copy, Default)]
pub struct StubPamBackend;

impl PamBackend for StubPamBackend {
    fn authenticate(&self, _: &str, _: &str, _: &str) -> Result<Box<dyn PamHandle>, PamError> {
        Err(PamError::Unavailable)
    }
}

/// One login. Dropping it closes the session.
pub struct PamSession {
    service: String,
    backend: Arc<dyn PamBackend>,
    handle: Option<Box<dyn PamHandle>>,
    env: BTreeMap<String, String>,
    open: bool,
}

impl fmt::Debug for PamSession {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PamSession")
            .field("service", &self.service)
            .field("open", &self.open)
            .finish_non_exhaustive()
    }
}

impl PamSession {
    /// # Errors
    ///
    /// When `service` is not a PAM service name.
    pub fn new(service: &str, backend: Arc<dyn PamBackend>) -> Result<Self, PamError> {
        validate_service_name(service)?;
        Ok(Self {
            service: service.into(),
            backend,
            handle: None,
            env: BTreeMap::new(),
            open: false,
        })
    }

    /// Checks the credentials.
    ///
    /// # Errors
    ///
    /// When either is malformed or the backend refuses them.
    pub fn authenticate(&mut self, username: &str, password: &str) -> Result<(), PamError> {
        validate_username(username)?;
        if password.contains('\0') {
            return Err(ValidationError::NullByte("password".into()).into());
        }
        self.handle = Some(
            self.backend
                .authenticate(&self.service, username, password)?,
        );
        Ok(())
    }

    /// Checks that the authenticated account may log in now.
    ///
    /// # Errors
    ///
    /// [`PamError::NotAuthenticated`] or [`PamError::Account`].
    pub fn acct_mgmt(&mut self) -> Result<(), PamError> {
        let handle = self.handle.as_mut().ok_or(PamError::NotAuthenticated)?;
        handle.acct_mgmt().map_err(PamError::Account)
    }

    /// Opens the session and collects its environment.
    ///
    /// # Errors
    ///
    /// [`PamError::NotAuthenticated`], [`PamError::OpenSession`], or an
    /// environment that cannot be passed to a child.
    pub fn open_session(&mut self) -> Result<(), PamError> {
        let handle = self.handle.as_mut().ok_or(PamError::NotAuthenticated)?;
        let env = handle.open_session().map_err(PamError::OpenSession)?;
        self.open = true;
        super::validate_env(&env)?;
        self.env = env;
        Ok(())
    }

    /// The environment PAM set for the session.
    #[must_use]
    pub fn env(&self) -> &BTreeMap<String, String> {
        &self.env
    }

    /// Closes the session if it is open. Idempotent.
    pub fn close_session(&mut self) {
        if let Some(mut handle) = self.handle.take() {
            if std::mem::take(&mut self.open) {
                handle.close_session();
            }
        }
    }
}

impl Drop for PamSession {
    fn drop(&mut self) {
        self.close_session();
    }
}
