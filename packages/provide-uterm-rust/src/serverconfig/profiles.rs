// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Saved connection profiles.

use std::fmt;
use std::fs::{self, OpenOptions};
use std::io::{self, Read as _, Write as _};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard, PoisonError};

use serde_json::Value;
use thiserror::Error;

use super::error::ConfigError;
use super::field::{Field, Read, Reader};
use super::session::{ConnectorTypes, SessionInputMode};
use super::value::{ConfigValue, Table};
use crate::hub::SharedClock;

/// The largest store read.
pub const MAX_PROFILE_STORE_BYTES: u64 = 64 * 1024 * 1024;

literal! {
    /// What a profile connects to.
    pub enum ProfileConnector {
        /// SSH.
        #[default]
        Ssh = "ssh",
        /// Telnet.
        Telnet = "telnet",
        /// A WebSocket.
        Websocket = "websocket",
        /// The restricted shell.
        Ushell = "ushell",
        /// A shell.
        Shell = "shell",
    }
}

literal! {
    /// Who may use a profile. Not a session's visibility.
    pub enum ProfileVisibility {
        /// Its owner.
        #[default]
        Private = "private",
        /// Everybody of the owner's tenant.
        Shared = "shared",
    }
}

/// A connection someone saved.
#[derive(Debug, Clone, PartialEq)]
pub struct ConnectionProfile {
    /// Its id.
    pub profile_id: String,
    /// Whose it is.
    pub owner: String,
    /// The owner's tenant, set by the server. People of another do not reach the
    /// profile.
    pub tenant_id: Option<String>,
    /// Its name.
    pub name: String,
    /// What it connects to.
    pub connector_type: ProfileConnector,
    /// The host.
    pub host: Option<String>,
    /// The port.
    pub port: Option<u16>,
    /// The user there.
    pub username: Option<String>,
    /// Its labels.
    pub tags: Vec<String>,
    /// Who may type in its sessions.
    pub input_mode: SessionInputMode,
    /// Record its sessions.
    pub recording_enabled: bool,
    /// Who may use it.
    pub visibility: ProfileVisibility,
    /// When it was made, in Unix seconds.
    pub created_at: f64,
    /// When it last changed, in Unix seconds.
    pub updated_at: f64,
}

/// What an update may change.
const MUTABLE_FIELDS: [&str; 8] = [
    "name",
    "host",
    "port",
    "username",
    "tags",
    "input_mode",
    "recording_enabled",
    "visibility",
];

impl Field for ConnectionProfile {
    fn read(value: &ConfigValue, known: &ConnectorTypes) -> Read<Self> {
        let mut reader = Reader::new(value, "ConnectionProfile", known)?;
        let profile_id = reader.required("profile_id", Ok);
        let owner = reader.required("owner", Ok);
        let tenant_id = reader.field("tenant_id", || None, Ok);
        let name = reader.required("name", Ok);
        let connector_type = reader.required("connector_type", Ok);
        let host = reader.field("host", || None, Ok);
        let port = reader.field("port", || None, Ok);
        let username = reader.field("username", || None, Ok);
        let tags = reader.field("tags", Vec::new, Ok);
        let input_mode = reader.field("input_mode", SessionInputMode::default, Ok);
        let recording_enabled = reader.field("recording_enabled", || false, Ok);
        let visibility = reader.field("visibility", ProfileVisibility::default, Ok);
        let created_at = reader.required("created_at", super::field::seconds("created_at"));
        let updated_at = reader.required("updated_at", super::field::seconds("updated_at"));
        let errors = reader.finish();
        if !errors.is_empty() {
            return Err(errors);
        }
        let read = || {
            Some(Self {
                profile_id: profile_id?,
                owner: owner?,
                tenant_id: tenant_id?,
                name: name?,
                connector_type: connector_type?,
                host: host?,
                port: port?,
                username: username?,
                tags: tags?,
                input_mode: input_mode?,
                recording_enabled: recording_enabled?,
                visibility: visibility?,
                created_at: created_at?,
                updated_at: updated_at?,
            })
        };
        read().ok_or(errors)
    }

    fn dump(&self) -> ConfigValue {
        let entries = [
            ("profile_id", self.profile_id.dump()),
            ("owner", self.owner.dump()),
            ("tenant_id", self.tenant_id.dump()),
            ("name", self.name.dump()),
            ("connector_type", self.connector_type.dump()),
            ("host", self.host.dump()),
            ("port", self.port.dump()),
            ("username", self.username.dump()),
            ("tags", self.tags.dump()),
            ("input_mode", self.input_mode.dump()),
            ("recording_enabled", self.recording_enabled.dump()),
            ("visibility", self.visibility.dump()),
            ("created_at", self.created_at.dump()),
            ("updated_at", self.updated_at.dump()),
        ];
        let entries = entries.into_iter();
        ConfigValue::Table(entries.map(|(k, v)| (k.to_owned(), v)).collect())
    }
}

impl ConnectionProfile {
    /// Reads and checks a profile.
    ///
    /// # Errors
    ///
    /// [`ConfigError::Invalid`] with every refusal.
    pub fn from_value(value: &ConfigValue) -> Result<Self, ConfigError> {
        <Self as Field>::read(value, &ConnectorTypes::default()).map_err(ConfigError::Invalid)
    }

    /// The profile as a document.
    #[must_use]
    pub fn to_value(&self) -> ConfigValue {
        Field::dump(self)
    }
}

/// Why the store could not do what it was asked.
#[derive(Debug, Error)]
#[non_exhaustive]
pub enum ProfileError {
    /// The file is not a list of valid profiles.
    #[error("Profiles store is corrupt at {}: {reason}", path.display())]
    Corrupt {
        /// The file.
        path: PathBuf,
        /// What is wrong with it.
        reason: String,
    },
    /// The profile or the change to it is not valid.
    #[error(transparent)]
    Invalid(#[from] ConfigError),
    /// The file could not be read or written.
    #[error("cannot access the profiles store at {}: {source}", path.display())]
    Io {
        /// The file.
        path: PathBuf,
        /// Why.
        source: io::Error,
    },
}

/// The profiles in one JSON file, replaced whole at each change.
///
/// The calls block on the file and on each other; from async code, use
/// `spawn_blocking`.
pub struct FileProfileStore {
    directory: PathBuf,
    clock: SharedClock,
    lock: Mutex<()>,
}

impl FileProfileStore {
    /// A store in `directory`, which the first write creates. Profiles that
    /// others could read are taken from them.
    #[must_use]
    pub fn new(directory: impl Into<PathBuf>, clock: SharedClock) -> Self {
        let store = Self {
            directory: directory.into(),
            clock,
            lock: Mutex::new(()),
        };
        // Profiles hold logins.
        crate::fileio::keep_to_owner(&store.path());
        store
    }

    fn path(&self) -> PathBuf {
        self.directory.join("profiles.json")
    }

    fn locked(&self) -> MutexGuard<'_, ()> {
        // The lock guards the file, which every write replaces whole.
        self.lock.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn io_error(&self, source: io::Error) -> ProfileError {
        let path = self.path();
        ProfileError::Io { path, source }
    }

    fn read(&self) -> Result<Vec<ConnectionProfile>, ProfileError> {
        let corrupt = |reason: String| ProfileError::Corrupt {
            path: self.path(),
            reason,
        };
        let file = match fs::File::open(self.path()) {
            Ok(file) => file,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
            Err(error) => return Err(self.io_error(error)),
        };
        let mut data = Vec::new();
        file.take(MAX_PROFILE_STORE_BYTES + 1)
            .read_to_end(&mut data)
            .map_err(|error| self.io_error(error))?;
        if data.len() as u64 > MAX_PROFILE_STORE_BYTES {
            return Err(corrupt(format!(
                "larger than {MAX_PROFILE_STORE_BYTES} bytes"
            )));
        }
        let data: Value =
            serde_json::from_slice(&data).map_err(|error| corrupt(error.to_string()))?;
        let known = ConnectorTypes::default();
        <Vec<ConnectionProfile> as Field>::read(&ConfigValue::from(&data), &known)
            .map_err(|errors| corrupt(ConfigError::Invalid(errors).to_string()))
    }

    fn write(&self, profiles: &[ConnectionProfile]) -> Result<(), ProfileError> {
        // A profile built by hand can hold what a config could not.
        let profiles = profiles.iter().map(|profile| {
            let value = profile.to_value();
            ConnectionProfile::from_value(&value)?;
            Ok(value.to_json().unwrap_or(Value::Null))
        });
        let profiles = profiles.collect::<Result<Vec<Value>, ConfigError>>()?;
        let text = serde_json::to_vec_pretty(&profiles)
            .map_err(|error| self.io_error(io::Error::other(error)))?;
        let replace = || {
            create_private_dir(&self.directory)?;
            let temporary = self.directory.join("profiles.tmp");
            write_private(&temporary, &text)?;
            fs::rename(&temporary, self.path())
        };
        replace().map_err(|error| self.io_error(error))
    }

    /// The profiles `owner` may use: theirs and the shared ones. All of them
    /// without an owner.
    ///
    /// # Errors
    ///
    /// The store is corrupt or cannot be read.
    pub fn list_profiles(
        &self,
        owner: Option<&str>,
    ) -> Result<Vec<ConnectionProfile>, ProfileError> {
        let _guard = self.locked();
        let mut profiles = self.read()?;
        if let Some(owner) = owner {
            profiles.retain(|p| p.owner == owner || p.visibility == ProfileVisibility::Shared);
        }
        Ok(profiles)
    }

    /// The profile with this id.
    ///
    /// # Errors
    ///
    /// As [`list_profiles`](Self::list_profiles).
    pub fn get_profile(&self, profile_id: &str) -> Result<Option<ConnectionProfile>, ProfileError> {
        let _guard = self.locked();
        let mut profiles = self.read()?.into_iter();
        Ok(profiles.find(|p| p.profile_id == profile_id))
    }

    /// Adds a profile.
    ///
    /// # Errors
    ///
    /// The profile is not valid, or the store cannot be read or written.
    pub fn create_profile(
        &self,
        profile: ConnectionProfile,
    ) -> Result<ConnectionProfile, ProfileError> {
        let _guard = self.locked();
        let mut profiles = self.read()?;
        profiles.push(profile.clone());
        self.write(&profiles)?;
        Ok(profile)
    }

    /// Changes a profile; what may not change is ignored. `None` without
    /// such a profile.
    ///
    /// # Errors
    ///
    /// The result is not valid, or the store cannot be read or written.
    pub fn update_profile(
        &self,
        profile_id: &str,
        updates: &Table,
    ) -> Result<Option<ConnectionProfile>, ProfileError> {
        let _guard = self.locked();
        let mut profiles = self.read()?;
        let Some(profile) = profiles.iter_mut().find(|p| p.profile_id == profile_id) else {
            return Ok(None);
        };
        let ConfigValue::Table(mut data) = profile.to_value() else {
            return Ok(None);
        };
        for (key, value) in updates {
            if MUTABLE_FIELDS.contains(&key.as_str()) {
                data.insert(key.clone(), value.clone());
            }
        }
        data.insert("updated_at".to_owned(), self.clock.wall().dump());
        let updated = ConnectionProfile::from_value(&ConfigValue::Table(data))?;
        *profile = updated.clone();
        self.write(&profiles)?;
        Ok(Some(updated))
    }

    /// Removes a profile, and says whether there was one.
    ///
    /// # Errors
    ///
    /// The store cannot be read or written.
    pub fn delete_profile(&self, profile_id: &str) -> Result<bool, ProfileError> {
        let _guard = self.locked();
        let mut profiles = self.read()?;
        let before = profiles.len();
        profiles.retain(|p| p.profile_id != profile_id);
        if profiles.len() == before {
            return Ok(false);
        }
        self.write(&profiles)?;
        Ok(true)
    }
}

impl fmt::Debug for FileProfileStore {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let mut store = f.debug_struct("FileProfileStore");
        store
            .field("directory", &self.directory)
            .finish_non_exhaustive()
    }
}

fn create_private_dir(path: &Path) -> io::Result<()> {
    let mut builder = fs::DirBuilder::new();
    builder.recursive(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt as _;
        builder.mode(0o700);
    }
    builder.create(path)
}

/// Writes a new file only its owner can read. One left by a crash is
/// replaced, not written through.
fn write_private(path: &Path, data: &[u8]) -> io::Result<()> {
    match fs::remove_file(path) {
        Err(error) if error.kind() != io::ErrorKind::NotFound => return Err(error),
        _ => {}
    }
    let mut options = OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt as _;
        options.mode(0o600);
    }
    let mut file = options.open(path)?;
    file.write_all(data)?;
    file.sync_all()
}
