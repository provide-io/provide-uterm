// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Configuration of the hosted server: the schema, its defaults, its
//! validation and the TOML loader.
//!
//! The Python reference validates with Pydantic, and this module keeps its
//! reading rules exactly: unknown keys are refused in every table, the `"30"`
//! and `30.0` spellings of a whole number are accepted, a field's own check
//! runs before the table's, and a refusal carries Pydantic's message plus the
//! path of the setting it is about. [`config_from_mapping`] merges a document
//! over the defaults and validates the whole; [`load_server_config`] reads a
//! TOML file.
//!
//! On top of the reference, values that can only be a mistake are refused
//! here: a port over 65535, a negative or non-finite timeout, a path with a
//! NUL in it, an oversized file.
//!
//! Secrets are held as [`Secret`], and connector settings as
//! [`ConnectorConfig`]; neither shows its content through `Debug`.
//! `to_value` is the one way to get them out as a document, and what it
//! returns must not be logged.

#[macro_use]
mod macros;

mod auth;
mod egress_proxy;
mod error;
mod field;
mod gateway;
mod load;
mod pam;
mod profiles;
mod root;
mod sections;
mod session;
#[cfg(test)]
mod tests;
mod url;
mod value;

pub(crate) use auth::is_blank;
pub use auth::{AuthConfig, IdentityProvider};
pub use egress_proxy::EgressProxy;
pub use error::{ConfigError, ErrorDetail, ErrorKind, Loc};
pub use field::Secret;
pub use gateway::GatewayConfig;
pub use load::{
    config_from_mapping, config_from_toml, load_server_config, LoadOptions, MAX_CONFIG_BYTES,
};
pub use pam::{CaptureOwner, CaptureSocketMode, PamConfig, PamMode};
pub use profiles::{
    ConnectionProfile, FileProfileStore, ProfileConnector, ProfileError, ProfileVisibility,
    MAX_PROFILE_STORE_BYTES,
};
pub use root::{InvalidFramePolicy, JoinScreenTimeout, UtermServerConfig};
pub use sections::{
    AuditConfig, ControlChannelMode, ControlPlaneBackend, ControlPlaneConfig, CookieSameSite,
    Environment, GovernanceConfig, GraphicalTargetConfig, OutputPolicy, ProfileStoreConfig,
    RecordingConfig, RecordingStoreType, SecurityConfig, SecurityMode, ServerBindConfig,
    SessionPersistenceConfig, TokenTransport, TunnelConfig, UiConfig, WebhooksConfig,
    FITADDON_CDN_DEFAULT, FONTS_CDN_DEFAULT, MAX_PREVIOUS_KEEP_DAYS, MAX_PREVIOUS_SCROLLBACK_LINES,
    XTERM_CDN_DEFAULT,
};
pub(crate) use session::session_id_fault;
pub use session::{
    ConnectorTypes, KeystrokeQueue, SessionDefinition, SessionInputMode, Visibility,
    ADMIN_ONLY_CONNECTOR_TYPES, BUILTIN_CONNECTOR_TYPES, HOST_CONNECTOR_TYPES,
    MAX_SESSION_ID_BYTES,
};
pub use url::{is_loopback_host, mount_prefix, require_secure_url};
pub use value::{ConfigValue, ConnectorConfig, Table};
