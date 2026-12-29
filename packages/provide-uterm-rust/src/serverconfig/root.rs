// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! The whole config.

use super::auth::AuthConfig;
use super::error::ErrorDetail;
use super::field::{at_least, in_range};
use super::pam::PamConfig;
use super::sections::{
    AuditConfig, ControlPlaneConfig, Environment, GovernanceConfig, GraphicalTargetConfig,
    ProfileStoreConfig, RecordingConfig, SecurityConfig, ServerBindConfig,
    SessionPersistenceConfig, TunnelConfig, UiConfig, WebhooksConfig,
};
use super::session::SessionDefinition;
use crate::hub::MIN_RATE_PER_SEC;
use crate::pycompat::float_repr;

literal! {
    /// What a late viewer gets when a worker does not answer in five seconds.
    pub enum JoinScreenTimeout {
        #[default]
        Keep = "keep",
        Retry = "retry",
        Warn = "warn",
    }
}

literal! {
    /// What a malformed frame from a worker does.
    pub enum InvalidFramePolicy {
        /// Only the frame is lost.
        #[default]
        Drop = "drop",
        /// The worker is disconnected.
        Reject = "reject",
    }
}

/// Refuses a rate that would not behave as written. An infinite one is no
/// limit at all, and a bucket holds one second of its rate, so one below 1
/// never holds the whole token a call costs. A NaN fails both tests.
fn rate(name: &'static str) -> impl FnOnce(f64) -> Result<f64, ErrorDetail> {
    move |value| {
        if value.is_finite() && value >= MIN_RATE_PER_SEC {
            return Ok(value);
        }
        let rule = if value.is_finite() {
            ""
        } else {
            "a finite number "
        };
        Err(ErrorDetail::value(format!(
            "{name} must be {rule}>= {}, got: {}",
            float_repr(MIN_RATE_PER_SEC),
            float_repr(value)
        )))
    }
}

model! {
    /// The configuration of a server.
    pub struct UtermServerConfig {
        /// Where it runs.
        environment: Environment = Environment::Production,
        /// Where it listens.
        server: ServerBindConfig = ServerBindConfig::default(),
        /// How callers prove who they are.
        auth: AuthConfig = AuthConfig { mode: "dev_token".to_owned(), ..AuthConfig::default() },
        /// Where the control plane keeps its state.
        control_plane: ControlPlaneConfig = ControlPlaneConfig::default(),
        /// The UI.
        ui: UiConfig = UiConfig::default(),
        /// What is recorded.
        recording: RecordingConfig = RecordingConfig::default(),
        /// Saved connection profiles.
        profiles: ProfileStoreConfig = ProfileStoreConfig::default(),
        /// Response headers and exposure.
        security: SecurityConfig = SecurityConfig::default(),
        /// Shared tunnels.
        tunnel: TunnelConfig = TunnelConfig::default(),
        /// Webhook deliveries.
        webhooks: WebhooksConfig = WebhooksConfig::default(),
        /// Capture sessions that outlive a restart.
        session_persistence: SessionPersistenceConfig = SessionPersistenceConfig::default(),
        /// The bridge to PAM logins.
        pam: PamConfig = PamConfig::default(),
        /// External policy and telemetry services.
        governance: GovernanceConfig = GovernanceConfig::default(),
        /// The tamper-evident audit log.
        audit: AuditConfig = AuditConfig::default(),
        /// Accept a fan-out group with members nobody has seen.
        fanout_allow_unknown_members: bool = false,
        /// The sessions that exist from the start.
        sessions: Vec<SessionDefinition> = vec![SessionDefinition::provide_shell()],
        /// The graphical targets that exist from the start.
        graphical_targets: Vec<GraphicalTargetConfig> = Vec::new(),
        /// How long a session may be idle, 0 for ever.
        session_idle_timeout_s: i64 = 0 => at_least(0, "session_idle_timeout_s must be >= 0"),
        /// How long a stopped session is kept, 0 for ever.
        session_retention_s: i64 = 0 => at_least(0, "session_retention_s must be >= 0"),
        /// Messages a second from one browser.
        browser_rate_limit_per_sec: f64 = 300.0 => rate("browser_rate_limit_per_sec"),
        /// Hijack requests a second over REST.
        rest_acquire_rate_limit_per_sec: f64 = 5.0 => rate("rest_acquire_rate_limit_per_sec"),
        /// Hijack sends and steps a second over REST.
        rest_send_rate_limit_per_sec: f64 = 20.0 => rate("rest_send_rate_limit_per_sec"),
        /// Response to a missing initial screen.
        join_screen_timeout: JoinScreenTimeout = JoinScreenTimeout::Keep,
        /// What a malformed frame from a worker does.
        worker_frame_on_invalid: InvalidFramePolicy = InvalidFramePolicy::Drop,
        /// Browser connections one user may have.
        max_connections_per_principal: i64 = 25,
        /// Let a resume token that lost its hijack come back with its role.
        allow_stale_owner_role_resume: bool = false,
        /// The most workers registered at once.
        max_workers: i64 = 10_000 => in_range(1, i64::MAX, "max_workers must be >= 1"),
    }
}

impl UtermServerConfig {
    pub(super) fn read_with(
        value: &super::value::ConfigValue,
        known: &super::session::ConnectorTypes,
    ) -> super::field::Read<Self> {
        <Self as super::field::Field>::read(value, known)
    }
}
