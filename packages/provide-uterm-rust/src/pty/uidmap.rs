// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Which OS identity a child runs as. Reference `uid_map.py`.

use std::collections::BTreeMap;
use std::fmt;
use std::io;
use std::sync::Arc;

use thiserror::Error;

use super::config::{valid_id, MAX_ID};
use super::{validate_username, ValidationError};
use crate::pycompat::{parse_int, str_repr};

/// The shell of a user the database does not describe.
const DEFAULT_SHELL: &str = "/bin/sh";

/// The OS identity a child is launched as.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolvedUser {
    /// User id.
    pub uid: u32,
    /// Primary group id.
    pub gid: u32,
    /// Home directory.
    pub home: String,
    /// Login shell.
    pub shell: String,
    /// OS username, or the uid as text when it has none.
    pub name: String,
}

/// A user database entry has the same fields.
pub type UserRecord = ResolvedUser;

/// A resolution failure or a privilege-policy refusal.
#[derive(Debug, Error)]
pub enum UidMapError {
    /// The user does not exist.
    #[error("no such OS user: {}", str_repr(.0))]
    NoSuchUser(String),
    /// The identity is root's, which this map does not allow.
    #[error("resolving to privileged {uid}:{} is not allowed", .gid.map_or_else(|| "None".into(), |gid| gid.to_string()))]
    Privileged {
        /// The uid asked for.
        uid: u32,
        /// The gid, when one is known.
        gid: Option<u32>,
    },
    /// Half of a `uid:gid` spec is not a number.
    #[error("invalid literal for int() with base 10: {}", str_repr(.0))]
    NotANumber(String),
    /// A number no uid or gid can be.
    #[error("{kind} must be an integer from 0 to {MAX_ID}; got {id}")]
    IdOutOfRange {
        /// `uid` or `gid`.
        kind: &'static str,
        /// The number.
        id: i64,
    },
    /// The username is malformed.
    #[error(transparent)]
    Validation(#[from] ValidationError),
    /// The user database could not be read.
    #[error("user database lookup failed: {0}")]
    Lookup(#[from] io::Error),
}

/// Where users are looked up.
pub trait UserDatabase: Send + Sync {
    /// The user with this name.
    ///
    /// # Errors
    ///
    /// When the database cannot be read, as opposed to not listing the user.
    fn by_name(&self, name: &str) -> io::Result<Option<UserRecord>>;
    /// The user with this uid.
    ///
    /// # Errors
    ///
    /// As [`Self::by_name`].
    fn by_uid(&self, uid: u32) -> io::Result<Option<UserRecord>>;
}

/// The system's users, through the platform name service. Unlike the Go
/// port's `os/user` this reports the login shell on every platform.
#[cfg(unix)]
#[derive(Debug, Clone, Copy, Default)]
pub struct SystemUsers;

#[cfg(unix)]
fn record(user: nix::unistd::User) -> UserRecord {
    let shell = user.shell.to_string_lossy().into_owned();
    UserRecord {
        uid: user.uid.as_raw(),
        gid: user.gid.as_raw(),
        home: user.dir.to_string_lossy().into_owned(),
        // passwd(5): an empty field means the standard shell.
        shell: if shell.is_empty() {
            DEFAULT_SHELL.into()
        } else {
            shell
        },
        name: user.name,
    }
}

#[cfg(unix)]
impl UserDatabase for SystemUsers {
    fn by_name(&self, name: &str) -> io::Result<Option<UserRecord>> {
        Ok(nix::unistd::User::from_name(name)?.map(record))
    }

    fn by_uid(&self, uid: u32) -> io::Result<Option<UserRecord>> {
        let uid = nix::unistd::Uid::from_raw(uid);
        Ok(nix::unistd::User::from_uid(uid)?.map(record))
    }
}

/// Per-session overrides for [`UidMap::resolve`].
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ResolveOpts {
    /// An OS username, a uid, or `uid:gid`.
    pub run_as: Option<String>,
    /// An explicit uid; wins over everything else.
    pub run_as_uid: Option<u32>,
    /// An explicit gid.
    pub run_as_gid: Option<u32>,
}

/// Maps an application username to an OS identity: by explicit uid, then
/// `run_as`, then the table (`*` is the wildcard), then the user of that name.
///
/// Uid 0 and gid 0 are refused unless the map allows root.
#[derive(Clone)]
pub struct UidMap {
    table: BTreeMap<String, String>,
    allow_root: bool,
    users: Arc<dyn UserDatabase>,
}

impl fmt::Debug for UidMap {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("UidMap")
            .field("table", &self.table)
            .field("allow_root", &self.allow_root)
            .finish_non_exhaustive()
    }
}

impl UidMap {
    /// A map over the system's users.
    #[cfg(unix)]
    #[must_use]
    pub fn new(table: BTreeMap<String, String>, allow_root: bool) -> Self {
        Self::with_database(table, allow_root, Arc::new(SystemUsers))
    }

    /// A map over another user database.
    #[must_use]
    pub fn with_database(
        table: BTreeMap<String, String>,
        allow_root: bool,
        users: Arc<dyn UserDatabase>,
    ) -> Self {
        Self {
            table,
            allow_root,
            users,
        }
    }

    /// The identity for `username`. May block on the name service.
    ///
    /// # Errors
    ///
    /// When the name is malformed or unknown, or the identity is privileged.
    pub fn resolve(&self, username: &str, opts: &ResolveOpts) -> Result<ResolvedUser, UidMapError> {
        if !username.is_empty() {
            validate_username(username)?;
        }
        if let Some(uid) = opts.run_as_uid {
            return self.resolve_uid(uid.into(), opts.run_as_gid.map(i64::from));
        }
        let listed = |name| self.table.get(name).filter(|spec| !spec.is_empty());
        let spec = opts
            .run_as
            .as_ref()
            .or_else(|| listed(username))
            .or_else(|| listed("*"));
        match spec {
            Some(spec) => self.resolve_spec(spec, opts.run_as_gid),
            None => self.resolve_name(username, opts.run_as_gid),
        }
    }

    fn check_privilege(&self, uid: u32, gid: Option<u32>) -> Result<(), UidMapError> {
        if !self.allow_root && (uid == 0 || gid == Some(0)) {
            return Err(UidMapError::Privileged { uid, gid });
        }
        Ok(())
    }

    fn resolve_spec(&self, spec: &str, gid: Option<u32>) -> Result<ResolvedUser, UidMapError> {
        let number =
            |text: &str| parse_int(text).ok_or_else(|| UidMapError::NotANumber(text.into()));
        if let Some((uid, gid)) = spec.split_once(':') {
            return self.resolve_uid(number(uid)?, Some(number(gid)?));
        }
        match parse_int(spec) {
            Some(uid) => self.resolve_uid(uid, gid.map(i64::from)),
            None => self.resolve_name(spec, gid),
        }
    }

    /// An id outside `u32` is refused here: wrapped, 2**32 would be root.
    fn resolve_uid(&self, uid: i64, gid: Option<i64>) -> Result<ResolvedUser, UidMapError> {
        let valid = |kind, id| valid_id(id).ok_or(UidMapError::IdOutOfRange { kind, id });
        let uid = valid("uid", uid)?;
        let gid = gid.map(|gid| valid("gid", gid)).transpose()?;
        self.check_privilege(uid, gid)?;
        let user = self.users.by_uid(uid)?.unwrap_or_else(|| UserRecord {
            uid,
            gid: uid,
            home: "/".into(),
            shell: DEFAULT_SHELL.into(),
            name: uid.to_string(),
        });
        self.admit(user, gid)
    }

    fn resolve_name(&self, name: &str, gid: Option<u32>) -> Result<ResolvedUser, UidMapError> {
        if let Some(gid) = gid.filter(|gid| *gid > MAX_ID) {
            let id = gid.into();
            return Err(UidMapError::IdOutOfRange { kind: "gid", id });
        }
        let user = self
            .users
            .by_name(name)?
            .ok_or_else(|| UidMapError::NoSuchUser(name.into()))?;
        self.admit(user, gid)
    }

    /// Applies the gid override and the policy to the identity in full: a uid
    /// that names no group takes the account's own, which may be root's.
    fn admit(&self, user: UserRecord, gid: Option<u32>) -> Result<ResolvedUser, UidMapError> {
        let gid = gid.unwrap_or(user.gid);
        self.check_privilege(user.uid, Some(gid))?;
        Ok(ResolvedUser { gid, ..user })
    }
}
