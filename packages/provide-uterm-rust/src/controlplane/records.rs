// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! The persisted records.
//!
//! `Debug` shows a token value, target secret or command only as its length.

use std::fmt;

use super::limits::{
    id, opt_text, opt_time, text, time, MAX_ID_BYTES, MAX_NAME_BYTES, MAX_SECRET_BYTES,
    MAX_TEXT_BYTES,
};
use super::{ControlPlaneError, Result};

/// A value shown only by its length.
struct Redacted<'a>(&'a str);

impl fmt::Debug for Redacted<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "<redacted {} bytes>", self.0.len())
    }
}

/// Declares an enum stored as text.
macro_rules! text_enum {
    ($(#[$meta:meta])* $name:ident { $($(#[$vmeta:meta])* $variant:ident = $text:literal,)+ }) => {
        $(#[$meta])*
        #[derive(Debug, Clone, Copy, PartialEq, Eq)]
        pub enum $name { $($(#[$vmeta])* $variant,)+ }

        impl $name {
            /// The stored spelling.
            #[must_use]
            pub const fn as_str(self) -> &'static str {
                match self { $(Self::$variant => $text,)+ }
            }

            /// The value stored as `text`, if there is one.
            #[must_use]
            pub fn parse(text: &str) -> Option<Self> {
                match text { $($text => Some(Self::$variant),)+ _ => None }
            }
        }
    };
}

text_enum! {
    /// Who may see a session.
    Visibility {
        /// Everybody.
        Public = "public",
        /// Operators and administrators.
        Operator = "operator",
        /// Its owner and administrators.
        Private = "private",
    }
}

text_enum! {
    /// Where a session is in its life.
    LifecycleState {
        /// Waiting for a worker.
        Waiting = "waiting",
        /// Running.
        Running = "running",
        /// Stopped.
        Stopped = "stopped",
        /// Failed.
        Error = "error",
        /// Soft-deleted.
        Deleted = "deleted",
    }
}

text_enum! {
    /// The state of a command approval.
    ApprovalState {
        /// Awaiting a decision.
        Pending = "pending",
        /// Approved.
        Approved = "approved",
        /// Rejected.
        Rejected = "rejected",
    }
}

/// A session's lifecycle record. Times are epoch seconds, here and below.
#[derive(Debug, Clone, PartialEq)]
pub struct SessionRecord {
    /// Primary key.
    pub session_id: String,
    /// Display name.
    pub display_name: String,
    /// Connector kind, such as `pty` or `shell`.
    pub connector_type: String,
    /// Owning principal.
    pub owner: Option<String>,
    /// Who may see it.
    pub visibility: Visibility,
    /// Lifecycle state.
    pub lifecycle_state: LifecycleState,
    /// Creation time.
    pub created_at: f64,
    /// Last update time.
    pub updated_at: f64,
    /// Soft-delete time.
    pub deleted_at: Option<f64>,
}

impl SessionRecord {
    pub(super) fn validate(&self) -> Result<()> {
        id("session_id", &self.session_id)?;
        text("display_name", &self.display_name, MAX_NAME_BYTES)?;
        text("connector_type", &self.connector_type, MAX_NAME_BYTES)?;
        opt_text("owner", self.owner.as_ref(), MAX_NAME_BYTES)?;
        time("created_at", self.created_at)?;
        time("updated_at", self.updated_at)?;
        opt_time("deleted_at", self.deleted_at)
    }
}

/// A session's share or control token.
#[derive(Clone, PartialEq)]
pub struct SessionTokenRecord {
    /// The session; with `token_kind`, the primary key.
    pub session_id: String,
    /// What the token grants.
    pub token_kind: String,
    /// The token. Secret.
    pub token_value: String,
    /// Creation time.
    pub created_at: f64,
    /// Expiry time.
    pub expires_at: Option<f64>,
    /// Revocation time.
    pub revoked_at: Option<f64>,
}

impl SessionTokenRecord {
    pub(super) fn validate(&self) -> Result<()> {
        id("session_id", &self.session_id)?;
        id("token_kind", &self.token_kind)?;
        text("token_value", &self.token_value, MAX_SECRET_BYTES)?;
        time("created_at", self.created_at)?;
        opt_time("expires_at", self.expires_at)?;
        opt_time("revoked_at", self.revoked_at)
    }
}

impl fmt::Debug for SessionTokenRecord {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SessionTokenRecord")
            .field("session_id", &self.session_id)
            .field("token_kind", &self.token_kind)
            .field("token_value", &Redacted(&self.token_value))
            .field("created_at", &self.created_at)
            .field("expires_at", &self.expires_at)
            .field("revoked_at", &self.revoked_at)
            .finish()
    }
}

/// A single-use browser resume token.
#[derive(Clone, PartialEq)]
pub struct ResumeTokenRecord {
    /// The token, and the primary key. Secret.
    pub token_value: String,
    /// The session it resumes.
    pub session_id: String,
    /// The role it resumes with.
    pub role: String,
    /// Creation time.
    pub created_at: f64,
    /// Expiry time.
    pub expires_at: f64,
    /// Whether the browser held the hijack lease.
    pub was_hijack_owner: bool,
    /// Revocation time.
    pub revoked_at: Option<f64>,
    /// Who it was given to, as the server that gave it says it; `None` where it
    /// knows nobody by name.
    pub holder: Option<String>,
}

impl ResumeTokenRecord {
    pub(super) fn validate(&self) -> Result<()> {
        if self.token_value.is_empty() {
            return Err(ControlPlaneError::Invalid {
                field: "token_value",
                reason: "must not be empty",
            });
        }
        text("token_value", &self.token_value, MAX_SECRET_BYTES)?;
        id("session_id", &self.session_id)?;
        text("role", &self.role, MAX_NAME_BYTES)?;
        time("created_at", self.created_at)?;
        time("expires_at", self.expires_at)?;
        opt_time("revoked_at", self.revoked_at)?;
        opt_text("holder", self.holder.as_ref(), MAX_TEXT_BYTES)
    }
}

impl fmt::Debug for ResumeTokenRecord {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ResumeTokenRecord")
            .field("token_value", &Redacted(&self.token_value))
            .field("session_id", &self.session_id)
            .field("role", &self.role)
            .field("created_at", &self.created_at)
            .field("expires_at", &self.expires_at)
            .field("was_hijack_owner", &self.was_hijack_owner)
            .field("revoked_at", &self.revoked_at)
            .field("holder", &self.holder)
            .finish()
    }
}

/// A command awaiting, or given, an approval decision.
#[derive(Clone, PartialEq)]
pub struct ApprovalRecord {
    /// Primary key.
    pub approval_id: String,
    /// The session the command is for.
    pub session_id: String,
    /// The command text. May contain a credential.
    pub command: String,
    /// Who asked.
    pub requested_by: Option<String>,
    /// The decision.
    pub state: ApprovalState,
    /// Creation time.
    pub created_at: f64,
    /// Decision time.
    pub resolved_at: Option<f64>,
    /// Who decided.
    pub resolved_by: Option<String>,
}

impl ApprovalRecord {
    pub(super) fn validate(&self) -> Result<()> {
        id("approval_id", &self.approval_id)?;
        id("session_id", &self.session_id)?;
        text("command", &self.command, MAX_TEXT_BYTES)?;
        opt_text("requested_by", self.requested_by.as_ref(), MAX_NAME_BYTES)?;
        time("created_at", self.created_at)?;
        opt_time("resolved_at", self.resolved_at)?;
        opt_text("resolved_by", self.resolved_by.as_ref(), MAX_NAME_BYTES)
    }
}

impl fmt::Debug for ApprovalRecord {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ApprovalRecord")
            .field("approval_id", &self.approval_id)
            .field("session_id", &self.session_id)
            .field("command", &Redacted(&self.command))
            .field("requested_by", &self.requested_by)
            .field("state", &self.state)
            .field("created_at", &self.created_at)
            .field("resolved_at", &self.resolved_at)
            .field("resolved_by", &self.resolved_by)
            .finish()
    }
}

/// A session's hijack lease.
#[derive(Debug, Clone, PartialEq)]
pub struct LeaseRecord {
    /// Primary key.
    pub session_id: String,
    /// The hijack holding the lease.
    pub hijack_id: String,
    /// The holder.
    pub owner: String,
    /// Expiry time.
    pub lease_expires_at: f64,
    /// Creation time.
    pub created_at: f64,
    /// Soft-delete time.
    pub deleted_at: Option<f64>,
}

impl LeaseRecord {
    pub(super) fn validate(&self) -> Result<()> {
        id("session_id", &self.session_id)?;
        text("hijack_id", &self.hijack_id, MAX_ID_BYTES)?;
        text("owner", &self.owner, MAX_NAME_BYTES)?;
        time("lease_expires_at", self.lease_expires_at)?;
        time("created_at", self.created_at)?;
        opt_time("deleted_at", self.deleted_at)
    }
}

/// The persistence shape of a [`graphical::Definition`](crate::graphical::Definition).
#[derive(Clone, PartialEq)]
pub struct GraphicalTargetRecord {
    /// Primary key.
    pub target_id: String,
    /// Owning tenant; blank for a system target.
    pub tenant_id: String,
    /// Display name.
    pub display_name: String,
    /// Protocol name.
    pub protocol: String,
    /// `host:port`.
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
    /// Where the CA bundle is.
    pub ca_secret_ref: Option<String>,
    /// Where the client certificate is.
    pub client_cert_secret_ref: Option<String>,
    /// Where the client key is.
    pub client_key_secret_ref: Option<String>,
    /// Protocol-specific parameters, as JSON text; empty is stored as `{}`.
    pub config: String,
    /// Who created it.
    pub created_by: Option<String>,
    /// Creation time.
    pub created_at: f64,
    /// Who last updated it.
    pub updated_by: Option<String>,
    /// Last update time.
    pub updated_at: Option<f64>,
}

impl GraphicalTargetRecord {
    pub(super) fn validate(&self) -> Result<()> {
        id("target_id", &self.target_id)?;
        text("tenant_id", &self.tenant_id, MAX_ID_BYTES)?;
        text("display_name", &self.display_name, MAX_NAME_BYTES)?;
        text("protocol", &self.protocol, MAX_NAME_BYTES)?;
        opt_text("endpoint", self.endpoint.as_ref(), MAX_NAME_BYTES)?;
        opt_text("secret", self.secret.as_ref(), MAX_SECRET_BYTES)?;
        for (field, value) in [
            ("ca_secret_ref", &self.ca_secret_ref),
            ("client_cert_secret_ref", &self.client_cert_secret_ref),
            ("client_key_secret_ref", &self.client_key_secret_ref),
            ("created_by", &self.created_by),
            ("updated_by", &self.updated_by),
        ] {
            opt_text(field, value.as_ref(), MAX_NAME_BYTES)?;
        }
        text("config", &self.config, MAX_TEXT_BYTES)?;
        time("created_at", self.created_at)?;
        opt_time("updated_at", self.updated_at)
    }

    /// The JSON text to store: the column is `NOT NULL` and holds an object.
    pub(super) fn stored_config(&self) -> &str {
        if self.config.is_empty() {
            "{}"
        } else {
            &self.config
        }
    }
}

impl fmt::Debug for GraphicalTargetRecord {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("GraphicalTargetRecord")
            .field("target_id", &self.target_id)
            .field("tenant_id", &self.tenant_id)
            .field("display_name", &self.display_name)
            .field("protocol", &self.protocol)
            .field("endpoint", &self.endpoint)
            .field("secret", &self.secret.as_deref().map(Redacted))
            .field("width", &self.width)
            .field("height", &self.height)
            .field("is_system", &self.is_system)
            .field("is_static", &self.is_static)
            .field("config", &Redacted(&self.config))
            .field("created_by", &self.created_by)
            .field("created_at", &self.created_at)
            .field("updated_by", &self.updated_by)
            .field("updated_at", &self.updated_at)
            .finish_non_exhaustive()
    }
}

/// A public key and the person or program that it stands for.
#[derive(Debug, Clone, PartialEq)]
pub struct SshKeyRecord {
    /// Primary key: `SHA256:` and 43 characters.
    pub fingerprint: String,
    /// The type and the key, without a comment.
    pub public_key: String,
    /// The type, such as `ssh-ed25519`.
    pub key_type: String,
    /// What its owner calls it.
    pub name: String,
    /// Whom it stands for.
    pub subject_id: String,
    /// Their tenant, if they have one.
    pub tenant_id: Option<String>,
    /// What they may do with it.
    pub role: String,
    /// Creation time.
    pub created_at: f64,
    /// Who registered it.
    pub created_by: String,
    /// When its owner last signed in in the ordinary way.
    pub last_seen_at: f64,
    /// When it last opened a session.
    pub last_used_at: Option<f64>,
    /// Only a key that an admin added for somebody has an end, and only such a
    /// key goes without the idle limit.
    pub expires_at: Option<f64>,
}

impl SshKeyRecord {
    pub(super) fn validate(&self) -> Result<()> {
        id("fingerprint", &self.fingerprint)?;
        text("public_key", &self.public_key, MAX_SECRET_BYTES)?;
        text("key_type", &self.key_type, MAX_ID_BYTES)?;
        text("name", &self.name, MAX_NAME_BYTES)?;
        text("subject_id", &self.subject_id, MAX_NAME_BYTES)?;
        opt_text("tenant_id", self.tenant_id.as_ref(), MAX_NAME_BYTES)?;
        text("role", &self.role, MAX_ID_BYTES)?;
        time("created_at", self.created_at)?;
        text("created_by", &self.created_by, MAX_NAME_BYTES)?;
        time("last_seen_at", self.last_seen_at)?;
        opt_time("last_used_at", self.last_used_at)?;
        opt_time("expires_at", self.expires_at)
    }
}

/// The persisted audit-chain head.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AuditHead {
    /// Sequence number of the last record.
    pub seq: i64,
    /// Hash of the last record.
    pub record_hash: String,
}

impl AuditHead {
    pub(super) fn validate(seq: i64, record_hash: &str) -> Result<()> {
        if seq < 0 {
            return Err(ControlPlaneError::Invalid {
                field: "seq",
                reason: "must not be negative",
            });
        }
        text("record_hash", record_hash, MAX_ID_BYTES)
    }
}
