// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! The tables other than `[auth]` and `[pam]`.

use std::path::PathBuf;

use super::auth::is_blank;
use super::egress_proxy::EgressProxy;
use super::error::ErrorDetail;
use super::field::{at_least, in_range, optional_limit, seconds, Secret};
use super::session::Visibility;
use super::url::{clean_path, require_secure_url};
use super::value::ConnectorConfig;
use crate::defaults::{RECORDED_SCREEN_SETTLE_S, SERVER_HOST, SERVER_PORT};
use crate::pycompat::{float_repr, strip};

/// Where the dashboard loads xterm.js from.
pub const XTERM_CDN_DEFAULT: &str = "https://cdn.jsdelivr.net/npm/@xterm/xterm@6.0.0";
/// Where the dashboard loads the fit add-on from.
pub const FITADDON_CDN_DEFAULT: &str = "https://cdn.jsdelivr.net/npm/@xterm/addon-fit@0.11.0";
/// Where the dashboard loads its font from.
pub const FONTS_CDN_DEFAULT: &str =
    "https://fonts.googleapis.com/css2?family=Fira+Code:wght@400;700&display=swap";
/// The longest an ended capture session can be kept: ten years.
pub const MAX_PREVIOUS_KEEP_DAYS: i64 = 3650;
/// The most scrollback an ended capture session can keep.
pub const MAX_PREVIOUS_SCROLLBACK_LINES: i64 = 10_000;

literal! {
    /// Where the server runs.
    pub enum Environment {
        /// A developer's machine.
        Dev = "dev",
        /// Anywhere else.
        #[default]
        Production = "production",
    }
}

literal! {
    /// What a recording does with control frames.
    pub enum ControlChannelMode {
        /// Leaves them out.
        #[default]
        Exclude = "exclude",
        /// Keeps them as they were on the wire.
        Wire = "wire",
    }
}

literal! {
    /// Where recordings go.
    pub enum RecordingStoreType {
        /// Files under `directory`.
        #[default]
        Local = "local",
        /// Memory.
        Memory = "memory",
        /// Nowhere.
        Null = "null",
        /// `webhook_url`.
        Webhook = "webhook",
    }
}

literal! {
    /// Where the control plane keeps its state.
    pub enum ControlPlaneBackend {
        /// Memory.
        #[default]
        Memory = "memory",
        /// The database at `database_url`.
        Sqlite = "sqlite",
    }
}

literal! {
    /// The set of security headers sent.
    pub enum SecurityMode {
        /// Everything on.
        #[default]
        Strict = "strict",
        /// Relaxed, for development.
        Dev = "dev",
    }
}

literal! {
    /// How a share token travels.
    pub enum TokenTransport {
        /// In the URL.
        Query = "query",
        /// In a cookie.
        #[default]
        Cookie = "cookie",
        /// Either.
        Both = "both",
    }
}

literal! {
    /// The `SameSite` of the share cookie.
    pub enum CookieSameSite {
        /// Sent on top-level navigation from elsewhere.
        #[default]
        Lax = "lax",
        /// Never sent from elsewhere.
        Strict = "strict",
        /// Always sent.
        None = "none",
    }
}

model! {
    /// The tamper-evident audit log.
    pub struct AuditConfig {
        /// Keep one.
        chain_enabled: bool = false,
        /// The append-only file it goes to; required when it is kept.
        chain_file: Option<String> = None,
    }
    rules |audit: &mut AuditConfig| {
        let file = audit.chain_file.as_deref().unwrap_or_default();
        if audit.chain_enabled && strip(file).is_empty() {
            return Err(ErrorDetail::value(
                "audit.chain_enabled requires audit.chain_file (the append-only WORM log path)",
            ));
        }
        Ok(())
    };
}

model! {
    /// Where the UI is mounted and what it loads.
    pub struct UiConfig {
        /// The application's mount path.
        app_path: String = "/app".to_owned() => |path: String| Ok(clean_path(&path, "/app")),
        /// The static assets' mount path.
        assets_path: String = "/_terminal".to_owned()
            => |path: String| Ok(clean_path(&path, "/_terminal")),
        /// The xterm.js package.
        xterm_cdn: String = XTERM_CDN_DEFAULT.to_owned(),
        /// The fit add-on package.
        fitaddon_cdn: String = FITADDON_CDN_DEFAULT.to_owned(),
        /// The font stylesheet.
        fonts_cdn: String = FONTS_CDN_DEFAULT.to_owned(),
        /// The subresource-integrity hash of xterm.js.
        xterm_cdn_integrity: String = String::new(),
        /// The subresource-integrity hash of the fit add-on.
        fitaddon_cdn_integrity: String = String::new(),
    }
}

/// Written so that a NaN is refused. A screen is recorded whole, so an
/// interval under the settle period fills the disk, and an infinite one
/// records a single screen.
fn screen_interval(value: f64) -> Result<f64, ErrorDetail> {
    if value == 0.0 || (value.is_finite() && value >= RECORDED_SCREEN_SETTLE_S) {
        return Ok(value);
    }
    Err(ErrorDetail::value(format!(
        "recording.screen_interval_s must be 0 (only screens sent to a viewer) or a \
         finite number of seconds >= {}, got: {}",
        float_repr(RECORDED_SCREEN_SETTLE_S),
        float_repr(value)
    )))
}

model! {
    /// What is recorded of a session, and where it goes.
    pub struct RecordingConfig {
        /// Record every session that does not say otherwise.
        enabled_by_default: bool = false,
        /// Where the files go.
        directory: PathBuf = PathBuf::from(".uterm-recordings"),
        /// The largest a recording grows, 0 for no limit.
        max_bytes: i64 = 0
            => at_least(0, "recording.max_bytes must be >= 0 (0 = unlimited)"),
        /// How long a recording is kept, 0 for ever.
        retention_s: i64 = 0
            => at_least(0, "recording.retention_s must be >= 0 (0 = keep indefinitely)"),
        /// What happens to control frames.
        control_channel_mode: ControlChannelMode = ControlChannelMode::Exclude,
        /// Mask what looks like a secret.
        redact_sensitive: bool = true,
        /// Where recordings go.
        store_type: RecordingStoreType = RecordingStoreType::Local,
        /// The webhook store.
        webhook_url: Option<String> = None,
        /// The secret its deliveries are signed with.
        webhook_secret: Option<Secret> = None,
        /// How long a delivery may take.
        webhook_timeout_s: f64 = 2.0 => seconds("recording.webhook_timeout_s"),
        /// How often a batch is sent.
        flush_interval_s: f64 = 5.0 => seconds("recording.flush_interval_s"),
        /// How many events make a batch.
        flush_batch_size: i64 = 100 => at_least(1, "recording.flush_batch_size must be >= 1"),
        /// How often, at most, a session's own screen is recorded as it
        /// changes. 0 records only the screens sent to a viewer.
        screen_interval_s: f64 = 0.0 => screen_interval,
    }
    rules |recording: &mut RecordingConfig| {
        require_secure_url(recording.webhook_url.as_deref(), "recording.webhook_url")
    };
}

model! {
    /// Where the control plane keeps its state.
    pub struct ControlPlaneConfig {
        /// The store.
        backend: ControlPlaneBackend = ControlPlaneBackend::Memory,
        /// The database, whose URL can carry a password.
        database_url: Option<Secret> = None,
        /// How often expired rows are looked for.
        reap_interval_s: i64 = 3600 => at_least(1, "control_plane.reap_interval_s must be > 0"),
        /// How long a deleted or expired row is kept.
        reap_retention_s: i64 = 604_800 => at_least(
            0,
            "control_plane.reap_retention_s must be >= 0 (0 = reap as soon as past expiry)"
        ),
    }
    rules |plane: &mut ControlPlaneConfig| {
        if plane.backend == ControlPlaneBackend::Sqlite && is_blank(plane.database_url.as_ref()) {
            return Err(ErrorDetail::value(
                "control_plane.database_url is required when control_plane.backend='sqlite'",
            ));
        }
        Ok(())
    };
}

model! {
    /// Response headers and exposure.
    pub struct SecurityConfig {
        /// The set of headers.
        mode: SecurityMode = SecurityMode::Strict,
        /// The operator means to serve the relaxed set beyond loopback.
        dev_mode_acknowledged: bool = false,
        /// `Content-Security-Policy`.
        csp: Option<String> = None,
        /// `Strict-Transport-Security`.
        hsts: Option<String> = None,
        /// `X-Frame-Options`.
        x_frame_options: Option<String> = None,
        /// `X-Content-Type-Options`.
        x_content_type_options: Option<String> = None,
        /// `Referrer-Policy`.
        referrer_policy: Option<String> = None,
        /// `Permissions-Policy`.
        permissions_policy: Option<String> = None,
        /// Refuse connector targets on private networks. Cloud metadata
        /// addresses are refused in any case.
        block_private_connector_targets: bool = false,
        /// Keep `fetch`, `render` and `cast` of a `ushell` to the internet.
        /// Only admins use one, and without this they reach whatever the
        /// server does. Switch it on in a cloud, whose metadata address hands
        /// out the server's own credentials.
        ushell_block_private_addresses: bool = false,
        /// The visibility of a session that names none.
        default_session_visibility: Visibility = Visibility::Public,
        /// The proxy every webhook request leaves through: `http://` or
        /// `https://`, a host and a port, optionally with credentials. Without
        /// it, each goes straight to the addresses that were checked. The
        /// proxies that the environment names are never asked.
        ///
        /// Addresses in a webhook's URL are checked here all the same, and
        /// loopback, where it is permitted, is dialled directly. Other names go
        /// to the proxy unresolved, and refusing internal addresses is then its
        /// task. There is no fallback to a direct connection. Connectors (SSH,
        /// telnet, WebSocket, VNC) do not use it.
        egress_proxy_url: Option<EgressProxy> = None,
    }
}

model! {
    /// Shared tunnels.
    pub struct TunnelConfig {
        /// How long a share token lives.
        token_ttl_s: i64 = 3600 => at_least(60, "tunnel.token_ttl_s must be >= 60"),
        /// How it travels.
        token_transport: TokenTransport = TokenTransport::Cookie,
        /// The cookie's `Secure`.
        cookie_secure: bool = true,
        /// The cookie's `SameSite`.
        cookie_samesite: CookieSameSite = CookieSameSite::Lax,
        /// Tie a token to the address that first used it.
        ip_binding: bool = false,
    }
}

fn absolute(dir: Option<PathBuf>) -> Result<Option<PathBuf>, ErrorDetail> {
    match dir {
        Some(dir) if !dir.is_absolute() => Err(ErrorDetail::value(format!(
            "session_persistence.state_dir must be an absolute path, got: {}",
            dir.display()
        ))),
        dir => Ok(dir),
    }
}

model! {
    /// PAM capture sessions kept across a restart, and after they end.
    pub struct SessionPersistenceConfig {
        /// Restore the live ones at startup.
        persist_capture: bool = false,
        /// How many days an ended one's last screen is kept, 0 for none.
        previous_keep_days: i64 = 0 => in_range(
            0,
            MAX_PREVIOUS_KEEP_DAYS,
            "session_persistence.previous_keep_days must be between 0 (keep no previous \
             sessions) and 3650"
        ),
        /// How much scrollback an ended one keeps.
        previous_scrollback_lines: i64 = 1000 => in_range(
            0,
            MAX_PREVIOUS_SCROLLBACK_LINES,
            "session_persistence.previous_scrollback_lines must be between 0 and 10000"
        ),
        /// Where the files go, absolute; required when either feature is on.
        state_dir: Option<PathBuf> = None => absolute,
    }
    rules |keep: &mut SessionPersistenceConfig| {
        if keep.state_dir.is_none() && (keep.persist_capture || keep.previous_keep_days > 0) {
            return Err(ErrorDetail::value(
                "session_persistence.state_dir is required when \
                 session_persistence.persist_capture is on or \
                 session_persistence.previous_keep_days is above 0",
            ));
        }
        Ok(())
    };
}

model! {
    /// Webhook deliveries.
    pub struct WebhooksConfig {
        /// Let one go to a loopback address.
        allow_loopback_destinations: bool = false,
    }
}

model! {
    /// Saved connection profiles.
    pub struct ProfileStoreConfig {
        /// Where the file goes.
        directory: PathBuf = PathBuf::from(".uterm-profiles"),
    }
}

model! {
    /// Where the server listens and how it is reached.
    pub struct ServerBindConfig {
        /// The address.
        host: String = SERVER_HOST.to_owned(),
        /// The port.
        port: u16 = SERVER_PORT,
        /// The URL clients use; derived from the bind when empty.
        public_base_url: String = String::new(),
        /// The name shown in the UI.
        title: String = "provide-uterm-server".to_owned(),
        /// This server's name among several.
        node_id: String = "default".to_owned(),
        /// The origins browsers may connect from.
        allowed_origins: Vec<String> = Vec::new(),
        /// The most sessions at once.
        max_sessions: Option<i64> = None,
    }
    rules |bind: &mut ServerBindConfig| {
        if bind.public_base_url.is_empty() {
            bind.assume_public_base_url(format!("http://{}:{}", bind.host, bind.port));
        }
        Ok(())
    };
    notes {
        /// What was taken for the address because nobody has written one out.
        assumed_base_url: Option<String>,
    }
}

impl ServerBindConfig {
    /// Takes `url` for the server's address, though nobody has said that it is.
    pub fn assume_public_base_url(&mut self, url: String) {
        self.assumed_base_url = Some(url.clone());
        self.public_base_url = url;
    }

    /// Whether `public_base_url` was written out.
    #[must_use]
    pub fn names_public_address(&self) -> bool {
        self.assumed_base_url.as_ref() != Some(&self.public_base_url)
    }
}

literal! {
    /// Which rules a hosted server applies to a reader's terminal output.
    pub enum OutputPolicy {
        /// No per-reader output policy.
        #[default]
        Off = "off",
        /// Built-in credential rules.
        Default = "default",
        /// Ask the configured operator service for each reader.
        Webhook = "webhook",
    }
}

model! {
    /// External policy and telemetry services.
    pub struct GovernanceConfig {
        /// Decides on input.
        policy_webhook_url: Option<String> = None,
        /// Sent with those calls as a bearer token. Nothing is signed with it.
        policy_webhook_secret: Option<Secret> = None,
        /// How long one may take.
        policy_webhook_timeout_s: f64 = 2.0 => seconds("governance.policy_webhook_timeout_s"),
        /// Which output rules to apply.
        output_policy: OutputPolicy = OutputPolicy::Off,
        /// A separate endpoint for per-reader redaction decisions.
        output_policy_webhook_url: Option<String> = None,
        /// Signs the question and requires a signed answer.
        output_policy_webhook_secret: Option<Secret> = None,
        /// Maximum duration of an output decision.
        output_policy_webhook_timeout_s: f64 = 2.0,
        /// Where workers are discovered.
        discovery_provider: String = "webhook".to_owned(),
        /// The registry workers are discovered from.
        registry_webhook_url: Option<String> = None,
        /// Sent with those calls as a bearer token. Nothing is signed with it.
        registry_webhook_secret: Option<Secret> = None,
        /// How often it is asked.
        registry_webhook_interval_s: f64 = 60.0
            => seconds("governance.registry_webhook_interval_s"),
        /// Decides who may do what.
        authz_webhook_url: Option<String> = None,
        /// Sent with those calls as a bearer token. Nothing is signed with it.
        authz_webhook_secret: Option<Secret> = None,
        /// How long one may take.
        authz_webhook_timeout_s: f64 = 2.0 => seconds("governance.authz_webhook_timeout_s"),
        /// Is told how people type.
        behavioral_audit_url: Option<String> = None,
        /// Sent with those calls as a bearer token. Nothing is signed with it.
        behavioral_audit_secret: Option<Secret> = None,
        /// How often it is told.
        behavioral_audit_interval_s: f64 = 30.0
            => seconds("governance.behavioral_audit_interval_s"),
        /// The fastest typing that is still human.
        behavioral_max_cps: Option<f64> = None => optional_limit("governance.behavioral_max_cps"),
        /// The steadiest typing that is still human.
        behavioral_min_jitter: Option<f64> = None
            => optional_limit("governance.behavioral_min_jitter"),
        /// Let input through when that service fails.
        behavioral_fail_open: bool = false,
        /// Is sent events.
        telemetry_webhook_url: Option<String> = None,
        /// Sent with those calls as a bearer token. Nothing is signed with it.
        telemetry_webhook_secret: Option<Secret> = None,
        /// How long one may take.
        telemetry_webhook_timeout_s: f64 = 2.0
            => seconds("governance.telemetry_webhook_timeout_s"),
        /// Connector plug-ins to load.
        external_connectors: Vec<String> = Vec::new(),
    }
    rules |governance: &mut GovernanceConfig| {
        let endpoint = governance.output_policy_webhook_url.as_deref();
        let secret = governance.output_policy_webhook_secret.as_ref();
        if governance.output_policy == OutputPolicy::Webhook {
            if endpoint.is_none_or(|url| strip(url).is_empty()) {
                return Err(ErrorDetail::value("governance.output_policy requires output_policy_webhook_url"));
            }
            if secret.is_some() && is_blank(secret) {
                return Err(ErrorDetail::value("governance.output_policy_webhook_secret must not be blank"));
            }
        } else if endpoint.is_some() || secret.is_some() {
            return Err(ErrorDetail::value("governance.output_policy must be webhook to configure its endpoint"));
        }
        let timeout = governance.output_policy_webhook_timeout_s;
        if !(timeout > 0.0 && timeout <= 60.0) {
            return Err(ErrorDetail::value("governance.output_policy_webhook_timeout_s must be in (0, 60]"));
        }
        require_secure_url(endpoint, "governance.output_policy_webhook_url")?;
        for (url, name) in [
            (&governance.policy_webhook_url, "governance.policy_webhook_url"),
            (&governance.registry_webhook_url, "governance.registry_webhook_url"),
            (&governance.authz_webhook_url, "governance.authz_webhook_url"),
            (&governance.behavioral_audit_url, "governance.behavioral_audit_url"),
            (&governance.telemetry_webhook_url, "governance.telemetry_webhook_url"),
        ] {
            require_secure_url(url.as_deref(), name)?;
        }
        Ok(())
    };
}

model! {
    /// A graphical target registered at startup.
    pub struct GraphicalTargetConfig {
        /// Its id.
        target_id: String = String::new(),
        /// The tenant it belongs to.
        tenant_id: String = String::new(),
        /// The protocol it speaks.
        protocol: String = "rfb".to_owned(),
        /// Its address.
        target_address: String = String::new(),
        /// Its name at the hypervisor.
        vm_name: Option<String> = None,
        /// Its name.
        name: String = String::new(),
        /// What it is.
        description: Option<String> = None,
        /// Whether it is offered.
        enabled: bool = true,
        /// The width of its screen.
        width: u32 = 640,
        /// The height of its screen.
        height: u32 = 480,
        /// Informational: a configured target is always static.
        is_static: bool = false,
        /// Settings of the protocol.
        config: ConnectorConfig = ConnectorConfig::default(),
    }
}
