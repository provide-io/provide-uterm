// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! `[pam]`.

use super::error::ErrorDetail;
use super::field::{Field, Read, Secret};
use super::session::{configured_tenant_id, ConnectorTypes};
use super::url::require_secure_url;
use super::value::ConfigValue;
use crate::pycompat::{float_repr, strip};

literal! {
    /// What the PAM module does with a login.
    pub enum PamMode {
        /// Reports it.
        #[default]
        Notify = "notify",
        /// Reports it and captures its terminal.
        Capture = "capture",
    }
}

literal! {
    /// How the owner of a capture session is found.
    pub enum CaptureOwner {
        /// The PAM login name.
        #[default]
        PamUser = "pam_user",
        /// The answer of `capture_owner_hook_url`.
        Hook = "hook",
        /// Nobody owns it.
        None = "none",
    }
}

/// The permissions of a capture socket.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum CaptureSocketMode {
    /// `0o600`: only this server's user connects.
    #[default]
    OwnerOnly,
    /// `0o660`: the socket directory's group connects too.
    OwnerAndGroup,
}

impl CaptureSocketMode {
    /// The mode bits.
    #[must_use]
    pub fn bits(self) -> u32 {
        match self {
            Self::OwnerOnly => 0o600,
            Self::OwnerAndGroup => 0o660,
        }
    }
}

/// Only an integer will do: `"432"` or `true` here is a mistake, not a mode.
impl Field for CaptureSocketMode {
    fn read(value: &ConfigValue, _: &ConnectorTypes) -> Read<Self> {
        let refusal = match value {
            ConfigValue::Int(0o600) => return Ok(Self::OwnerOnly),
            ConfigValue::Int(0o660) => return Ok(Self::OwnerAndGroup),
            ConfigValue::Int(value) => {
                let sign = if *value < 0 { "-" } else { "" };
                let octal = value.unsigned_abs();
                format!("pam.capture_socket_mode must be 0o600 or 0o660, got: {sign}0o{octal:o}")
            }
            _ => "pam.capture_socket_mode must be an integer: 0o600 or 0o660".to_owned(),
        };
        Err(vec![ErrorDetail::value(refusal)])
    }

    fn dump(&self) -> ConfigValue {
        ConfigValue::Int(self.bits().into())
    }
}

model! {
    /// The bridge to PAM logins.
    pub struct PamConfig {
        /// Where the PAM module reports logins.
        notify_socket: Option<String> = None,
        /// What is done with a login.
        mode: PamMode = PamMode::Notify,
        /// Start a session for each login.
        auto_session: bool = false,
        /// What such a session runs.
        auto_session_command: String = "/bin/bash".to_owned(),
        /// Another server the events go to.
        relay_url: Option<String> = None,
        /// The token it is called with.
        relay_token: Option<Secret> = None,
        /// Where capture sockets go; by default next to the notify socket.
        capture_socket_dir: Option<String> = None,
        /// How a capture session's owner is found.
        capture_owner: CaptureOwner = CaptureOwner::PamUser,
        /// The tenant that the sessions of this machine's logins are of. Without
        /// it they are of none: their owner without a tenant and the admins of the
        /// whole server reach them.
        tenant_id: Option<String> = None => configured_tenant_id,
        /// The service that names the owner.
        capture_owner_hook_url: Option<String> = None,
        /// The secret that signs both directions of that call.
        capture_owner_hook_secret: Option<Secret> = None,
        /// How long that service may take.
        capture_owner_hook_timeout_s: f64 = 1.0,
        /// The only users notify events are taken from.
        require_peer_uids: Option<Vec<u32>> = None,
        /// The permissions of the capture sockets.
        capture_socket_mode: CaptureSocketMode = CaptureSocketMode::OwnerOnly,
    }
    rules rules;
}

fn rules(pam: &mut PamConfig) -> Result<(), ErrorDetail> {
    require_secure_url(pam.relay_url.as_deref(), "pam.relay_url")?;
    require_secure_url(
        pam.capture_owner_hook_url.as_deref(),
        "pam.capture_owner_hook_url",
    )?;
    if pam.capture_owner == CaptureOwner::Hook {
        let is_given = |url: &String| !url.is_empty();
        // Blanks are no secret: anybody can guess them.
        let is_secret = |secret: &Secret| !strip(secret.expose()).is_empty();
        let missing = if !pam.capture_owner_hook_url.as_ref().is_some_and(is_given) {
            Some("url")
        } else if !pam
            .capture_owner_hook_secret
            .as_ref()
            .is_some_and(is_secret)
        {
            Some("secret")
        } else {
            None
        };
        if let Some(missing) = missing {
            return Err(ErrorDetail::value(format!(
                "pam.capture_owner_hook_{missing} is required when pam.capture_owner is hook"
            )));
        }
    }
    let timeout = pam.capture_owner_hook_timeout_s;
    if !(0.1..=5.0).contains(&timeout) {
        return Err(ErrorDetail::value(format!(
            "pam.capture_owner_hook_timeout_s must be between 0.1 and 5.0, got: {}",
            float_repr(timeout)
        )));
    }
    Ok(())
}
