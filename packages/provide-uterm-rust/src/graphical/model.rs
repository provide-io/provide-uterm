// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! The target definition.

use std::fmt;
use std::sync::LazyLock;

use jiff::{Timestamp, Unit};
use regex::Regex;
use serde_json::{Map, Value};

use super::{parse_litevirt_endpoint, parse_rfb_endpoint, GraphicalError};
use crate::controlplane::limits::{MAX_NAME_BYTES, MAX_SECRET_BYTES};
use crate::pycompat::{dumps_map, DumpsOptions};

/// The largest width or height, in pixels.
const MAX_DIMENSION: i64 = 8192;
/// Longest `config` object, in bytes of JSON.
const MAX_CONFIG_BYTES: usize = 64 * 1024;

// The reference anchors with `$`, which in Python and .NET also matches before
// one final newline. The shared corpus records that, so it is spelled out here.
const NAME_PATTERN: &str = r"\A[A-Za-z0-9][A-Za-z0-9_.-]{0,127}\n?\z";
const SECRET_REF_PATTERN: &str = r"\A(?:env:[A-Za-z_][A-Za-z0-9_]*\n?|file:/[^\x00]+)\z";

static NAME: LazyLock<Option<Regex>> = LazyLock::new(|| Regex::new(NAME_PATTERN).ok());
static SECRET_REF: LazyLock<Option<Regex>> = LazyLock::new(|| Regex::new(SECRET_REF_PATTERN).ok());

fn matches(pattern: &LazyLock<Option<Regex>>, text: &str) -> bool {
    pattern
        .as_ref()
        .is_some_and(|pattern| pattern.is_match(text))
}

/// How a target is reached.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Protocol {
    /// An in-process framebuffer.
    Memory,
    /// RFB (VNC).
    Rfb,
    /// A litevirt virtual machine, over gRPC.
    Litevirt,
}

impl Protocol {
    /// The wire spelling.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Memory => "memory",
            Self::Rfb => "rfb",
            Self::Litevirt => "litevirt",
        }
    }

    /// Reads a protocol name, ignoring case and surrounding white space.
    #[must_use]
    pub fn parse(name: &str) -> Option<Self> {
        let name = name.trim();
        [Self::Memory, Self::Rfb, Self::Litevirt]
            .into_iter()
            .find(|protocol| protocol.as_str().eq_ignore_ascii_case(name))
    }
}

/// A graphical console, secrets included. See [`public_copy`](Self::public_copy).
#[derive(Clone, PartialEq)]
pub struct Definition {
    /// The identifier, unique across tenants.
    pub target_id: String,
    /// The owning tenant; blank for a system target.
    pub tenant_id: String,
    /// Display name.
    pub display_name: String,
    /// Protocol name; [`validate`](Self::validate) normalises it.
    pub protocol: String,
    /// Where it is; [`validate`](Self::validate) normalises it to `host:port`.
    pub endpoint: Option<String>,
    /// The console password. Secret.
    pub secret: Option<String>,
    /// Width in pixels.
    pub width: i64,
    /// Height in pixels.
    pub height: i64,
    /// Whether it is a system target.
    pub is_system: bool,
    /// Whether it was seeded from configuration.
    pub is_static: bool,
    /// Where the CA bundle is: `env:NAME` or `file:/path`.
    pub ca_secret_ref: Option<String>,
    /// Where the client certificate is.
    pub client_cert_secret_ref: Option<String>,
    /// Where the client key is.
    pub client_key_secret_ref: Option<String>,
    /// Protocol-specific parameters, such as litevirt's `vm_name`. Not a
    /// secret: it survives [`public_copy`](Self::public_copy).
    pub config: Map<String, Value>,
    /// Who created it.
    pub created_by: Option<String>,
    /// Creation time, stamped by the registry.
    pub created_at: Timestamp,
    /// Who last updated it.
    pub updated_by: Option<String>,
    /// Last update time, stamped by the registry.
    pub updated_at: Option<Timestamp>,
}

impl Default for Definition {
    /// An unnamed 640x480 `rfb` target created now.
    fn default() -> Self {
        Self {
            target_id: String::new(),
            tenant_id: String::new(),
            display_name: String::new(),
            protocol: Protocol::Rfb.as_str().to_owned(),
            endpoint: None,
            secret: None,
            width: 640,
            height: 480,
            is_system: false,
            is_static: false,
            ca_secret_ref: None,
            client_cert_secret_ref: None,
            client_key_secret_ref: None,
            config: Map::new(),
            created_by: None,
            created_at: now(),
            updated_by: None,
            updated_at: None,
        }
    }
}

/// The current time, to the microsecond the wire and the database keep.
pub(super) fn now() -> Timestamp {
    to_micros(Timestamp::now())
}

/// Rounds to the microsecond.
pub(super) fn to_micros(at: Timestamp) -> Timestamp {
    at.round(Unit::Microsecond).unwrap_or(at)
}

impl Definition {
    /// Normalises `protocol` and `endpoint` and checks every field.
    ///
    /// # Errors
    ///
    /// [`ErrorCode::Invalid`](super::ErrorCode::Invalid), naming the first
    /// field that is wrong. The definition may be partly normalised.
    pub fn validate(&mut self) -> Result<(), GraphicalError> {
        if !matches(&NAME, &self.target_id) {
            return Err(GraphicalError::invalid(
                "target_id must be a safe identifier",
            ));
        }
        let protocol = Protocol::parse(&self.protocol)
            .ok_or(GraphicalError::invalid("unsupported protocol"))?;
        protocol.as_str().clone_into(&mut self.protocol);
        let parsed = match protocol {
            Protocol::Memory => None,
            Protocol::Rfb => Some(parse_rfb_endpoint(self.endpoint.as_deref())?),
            Protocol::Litevirt => Some(parse_litevirt_endpoint(self.endpoint.as_deref())?),
        };
        if let Some((host, port)) = parsed {
            self.endpoint = Some(if host.contains(':') {
                format!("[{host}]:{port}")
            } else {
                format!("{host}:{port}")
            });
        }
        if !(1..=MAX_DIMENSION).contains(&self.width) {
            return Err(GraphicalError::invalid("width out of range"));
        }
        if !(1..=MAX_DIMENSION).contains(&self.height) {
            return Err(GraphicalError::invalid("height out of range"));
        }
        if !self.tenant_id.trim().is_empty() && !matches(&NAME, &self.tenant_id) {
            return Err(GraphicalError::invalid("tenant_id is invalid"));
        }
        for reference in [
            &self.ca_secret_ref,
            &self.client_cert_secret_ref,
            &self.client_key_secret_ref,
        ]
        .into_iter()
        .flatten()
        {
            if !matches(&SECRET_REF, reference) {
                return Err(GraphicalError::invalid("invalid secret reference syntax"));
            }
        }
        self.check_sizes()
    }

    /// Bounds the free-form fields, which the reference leaves unbounded.
    fn check_sizes(&self) -> Result<(), GraphicalError> {
        let fits = |value: &Option<String>, max: usize| {
            value.as_ref().is_none_or(|value| value.len() <= max)
        };
        if self.tenant_id.len() > MAX_NAME_BYTES
            || self.display_name.len() > MAX_NAME_BYTES
            || !fits(&self.endpoint, MAX_NAME_BYTES)
            || !fits(&self.ca_secret_ref, MAX_NAME_BYTES)
            || !fits(&self.client_cert_secret_ref, MAX_NAME_BYTES)
            || !fits(&self.client_key_secret_ref, MAX_NAME_BYTES)
            || !fits(&self.created_by, MAX_NAME_BYTES)
            || !fits(&self.updated_by, MAX_NAME_BYTES)
            || !fits(&self.secret, MAX_SECRET_BYTES)
        {
            return Err(GraphicalError::invalid("field is too long"));
        }
        if self.config_json().len() > MAX_CONFIG_BYTES {
            return Err(GraphicalError::invalid("config is too large"));
        }
        Ok(())
    }

    /// `config` as Python stores it: `json.dumps(config, sort_keys=True)`.
    pub(super) fn config_json(&self) -> String {
        let options = DumpsOptions {
            sort_keys: true,
            ..DumpsOptions::PYTHON_DEFAULT
        };
        dumps_map(&self.config, &options)
    }

    /// A copy with the password and every secret reference stripped: the only
    /// form that serialises.
    #[must_use]
    pub fn public_copy(&self) -> PublicDefinition {
        PublicDefinition(Self {
            secret: None,
            ca_secret_ref: None,
            client_cert_secret_ref: None,
            client_key_secret_ref: None,
            ..self.clone()
        })
    }

    /// The `snake_case` wire object; unset fields and an empty `config` are
    /// omitted. Includes secrets if the definition still has them.
    pub(super) fn to_wire(&self) -> Map<String, Value> {
        let mut wire = Map::new();
        let mut put = |key: &str, value: Value| {
            wire.insert(key.to_owned(), value);
        };
        put("target_id", self.target_id.as_str().into());
        put("tenant_id", self.tenant_id.as_str().into());
        put("display_name", self.display_name.as_str().into());
        put("protocol", self.protocol.as_str().into());
        put("width", self.width.into());
        put("height", self.height.into());
        put("is_system", self.is_system.into());
        put("is_static", self.is_static.into());
        put("created_at", isoformat(self.created_at).into());
        for (key, value) in [
            ("endpoint", &self.endpoint),
            ("secret", &self.secret),
            ("ca_secret_ref", &self.ca_secret_ref),
            ("client_cert_secret_ref", &self.client_cert_secret_ref),
            ("client_key_secret_ref", &self.client_key_secret_ref),
            ("created_by", &self.created_by),
            ("updated_by", &self.updated_by),
        ] {
            if let Some(value) = value {
                put(key, value.as_str().into());
            }
        }
        if let Some(at) = self.updated_at {
            put("updated_at", isoformat(at).into());
        }
        if !self.config.is_empty() {
            put("config", Value::Object(self.config.clone()));
        }
        wire
    }
}

impl fmt::Debug for Definition {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let hidden = |value: &Option<String>| value.as_ref().map(|_| "<redacted>");
        f.debug_struct("Definition")
            .field("target_id", &self.target_id)
            .field("tenant_id", &self.tenant_id)
            .field("display_name", &self.display_name)
            .field("protocol", &self.protocol)
            .field("endpoint", &self.endpoint)
            .field("secret", &hidden(&self.secret))
            .field("width", &self.width)
            .field("height", &self.height)
            .field("is_system", &self.is_system)
            .field("is_static", &self.is_static)
            .field("ca_secret_ref", &hidden(&self.ca_secret_ref))
            .field(
                "client_cert_secret_ref",
                &hidden(&self.client_cert_secret_ref),
            )
            .field(
                "client_key_secret_ref",
                &hidden(&self.client_key_secret_ref),
            )
            .field("config_keys", &self.config.keys().collect::<Vec<_>>())
            .field("created_by", &self.created_by)
            .field("created_at", &self.created_at)
            .field("updated_by", &self.updated_by)
            .field("updated_at", &self.updated_at)
            .finish()
    }
}

/// A definition whose secrets have been stripped, fit to leave the server.
/// Made only by [`Definition::public_copy`].
#[derive(Debug, Clone, PartialEq)]
pub struct PublicDefinition(Definition);

impl PublicDefinition {
    /// The definition, without its secrets.
    #[must_use]
    pub const fn definition(&self) -> &Definition {
        &self.0
    }

    /// The wire object; unset fields and an empty `config` are omitted.
    #[must_use]
    pub fn to_wire(&self) -> Map<String, Value> {
        self.0.to_wire()
    }
}

impl serde::Serialize for PublicDefinition {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        self.to_wire().serialize(serializer)
    }
}

/// `datetime.isoformat()` of a UTC time.
fn isoformat(at: Timestamp) -> String {
    let seconds = at.strftime("%Y-%m-%dT%H:%M:%S");
    // Taken from the civil time, whose fraction is never negative.
    let time = at.to_zoned(jiff::tz::TimeZone::UTC);
    let micros = i32::from(time.millisecond()) * 1000 + i32::from(time.microsecond());
    if micros == 0 {
        format!("{seconds}+00:00")
    } else {
        format!("{seconds}.{micros:06}+00:00")
    }
}
