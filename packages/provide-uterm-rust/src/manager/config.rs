// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Manager configuration, its limits, and the environment it is read against.

use std::collections::BTreeMap;
use std::fmt;

use serde::Deserialize;

use crate::serverconfig::EgressProxy;

/// Most agents a manager may be configured to register.
pub const MAX_AGENTS_LIMIT: usize = 10_000;
/// Largest configuration document accepted.
pub const MAX_CONFIG_BYTES: usize = 1024 * 1024;

/// Seconds without a heartbeat before an agent is declared dead.
pub(super) const HEARTBEAT_TIMEOUT_S: f64 = 60.0;
/// Seconds between saves of the swarm state.
pub(super) const SAVE_INTERVAL_S: f64 = 60.0;
/// Seconds between timeseries samples.
pub(super) const TIMESERIES_INTERVAL_S: u64 = 20;
/// Seconds between supervision passes.
const HEALTH_CHECK_INTERVAL_S: u64 = 10;
/// Default seconds a spawn-policy webhook has to answer.
pub(super) const POLICY_WEBHOOK_TIMEOUT_S: f64 = 2.0;
/// Longest interval or timeout, in seconds, any field may hold.
const MAX_INTERVAL_S: f64 = 365.0 * 86_400.0;
/// Longest the policy webhook may be given to answer: a spawn waits on it.
const MAX_POLICY_WEBHOOK_TIMEOUT_S: f64 = 300.0;

const DEFAULT_HOST: &str = "127.0.0.1";
const DEFAULT_PORT: u16 = 2272;
const DEFAULT_CORS_ORIGIN: &str = "http://localhost:2272";
pub(super) const WORKER_TOKEN_ENV_VAR: &str = "UTERM_MANAGER_WORKER_TOKEN";

const LOG_LEVELS: [&str; 8] = [
    "critical", "fatal", "error", "warning", "warn", "info", "debug", "trace",
];

/// Why a configuration was refused.
#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub enum ConfigError {
    /// The document is larger than [`MAX_CONFIG_BYTES`].
    #[error("manager config is larger than {MAX_CONFIG_BYTES} bytes")]
    TooLarge,
    /// The document is not a JSON object of the expected field types.
    #[error("manager config is not valid: {0}")]
    Parse(String),
    /// A field holds a value outside its range.
    #[error("manager config: {field} {reason}")]
    Invalid {
        /// The offending field.
        field: &'static str,
        /// What it must be.
        reason: &'static str,
    },
}

fn invalid(field: &'static str, reason: &'static str) -> ConfigError {
    ConfigError::Invalid { field, reason }
}

/// Configuration of a swarm manager. Field names and defaults are those of
/// the Python `ManagerConfig`.
#[derive(Clone, Deserialize)]
#[serde(default)]
pub struct ManagerConfig {
    /// Service title.
    pub title: String,
    /// Bind host.
    pub host: String,
    /// Bind port; `0` asks the system for a free one.
    pub port: u16,
    /// Most agents the registry may hold.
    pub max_agents: usize,
    /// Log level name.
    pub log_level: String,

    /// Where the swarm state is persisted; empty disables persistence.
    pub state_file: String,
    /// Directory of the timeseries files; empty means `logs/metrics`.
    pub timeseries_dir: String,
    /// Directory of the worker logs; empty means `logs/workers`.
    pub log_dir: String,

    /// Seconds between supervision passes.
    pub health_check_interval_s: u64,
    /// Seconds without a heartbeat before an agent is declared dead.
    pub heartbeat_timeout_s: f64,
    /// Seconds between state saves; `0` means the default.
    pub save_interval_s: f64,
    /// Seconds between timeseries samples; `0` means the default.
    pub timeseries_interval_s: u64,

    /// Name of the variable holding the operator token.
    pub auth_token_env_var: String,
    /// Name of the variable holding the low-privilege fleet worker token.
    pub auth_worker_token_env_var: String,
    /// Refuse the raw fleet token on the self-report routes, accepting only
    /// the token derived for the agent named in the path.
    pub enforce_per_agent_worker_token: bool,
    /// Origins allowed to make credentialed cross-origin requests.
    pub cors_origins: Vec<String>,

    /// Dashboard page (accepted for config compatibility; not served).
    pub dashboard_html: String,
    /// Static asset directory (accepted for config compatibility; not served).
    pub static_dir: String,

    /// Prefix of the environment variables forwarded to workers.
    pub worker_env_prefix: String,
    /// Soft open-file limit for workers (not applied; see [`Self::unsupported`]).
    pub worker_rlimit_nofile_soft: u64,
    /// Hard open-file limit for workers (not applied).
    pub worker_rlimit_nofile_hard: u64,
    /// Address-space limit for workers in MiB (not applied).
    pub worker_rlimit_as_mb: u64,
    /// CPU-seconds limit for workers (not applied).
    pub worker_rlimit_cpu_s: u64,

    /// Directory that worker config files must live under.
    pub spawn_config_dir: String,

    /// Webhook that decides whether a spawn may proceed; empty disables it.
    pub spawn_policy_webhook_url: String,
    /// Key the webhook request and its answer are signed with.
    pub spawn_policy_webhook_secret: String,
    /// Seconds the webhook has to answer; `0` means the default.
    pub spawn_policy_webhook_timeout_s: f64,
    /// The proxy the webhook is reached through, `http(s)://host:port`. Without
    /// one the request goes straight to the addresses that were checked. The
    /// proxies of the environment are never used. It may hold credentials.
    pub egress_proxy_url: Option<String>,

    /// Stop when no client and no agent at work is left.
    pub auto_shutdown_enabled: bool,
    /// Seconds to wait before an auto-shutdown, once the last client is gone.
    pub auto_shutdown_grace_s: f64,

    /// Exact paths that need no token.
    pub auth_public_paths: Vec<String>,
    /// Path prefixes that need no token.
    pub auth_public_prefixes: Vec<String>,
}

impl Default for ManagerConfig {
    fn default() -> Self {
        let strings = |items: &[&str]| items.iter().map(|&s| s.to_owned()).collect();
        Self {
            title: "Swarm Manager".to_owned(),
            host: DEFAULT_HOST.to_owned(),
            port: DEFAULT_PORT,
            max_agents: 200,
            log_level: "info".to_owned(),
            state_file: String::new(),
            timeseries_dir: String::new(),
            log_dir: String::new(),
            health_check_interval_s: HEALTH_CHECK_INTERVAL_S,
            heartbeat_timeout_s: HEARTBEAT_TIMEOUT_S,
            save_interval_s: SAVE_INTERVAL_S,
            timeseries_interval_s: TIMESERIES_INTERVAL_S,
            auth_token_env_var: "UTERM_MANAGER_API_TOKEN".to_owned(),
            auth_worker_token_env_var: WORKER_TOKEN_ENV_VAR.to_owned(),
            enforce_per_agent_worker_token: false,
            cors_origins: strings(&[DEFAULT_CORS_ORIGIN]),
            dashboard_html: String::new(),
            static_dir: String::new(),
            worker_env_prefix: "UTERM_".to_owned(),
            worker_rlimit_nofile_soft: 0,
            worker_rlimit_nofile_hard: 0,
            worker_rlimit_as_mb: 0,
            worker_rlimit_cpu_s: 0,
            spawn_config_dir: String::new(),
            spawn_policy_webhook_url: String::new(),
            spawn_policy_webhook_secret: String::new(),
            spawn_policy_webhook_timeout_s: POLICY_WEBHOOK_TIMEOUT_S,
            egress_proxy_url: None,
            auto_shutdown_enabled: false,
            auto_shutdown_grace_s: 30.0,
            auth_public_paths: strings(&[
                "/",
                "/dashboard",
                "/hijack",
                "/hijack/",
                "/hijack/hijack.html",
            ]),
            auth_public_prefixes: strings(&["/static/", "/hijack/assets/"]),
        }
    }
}

/// Neither the webhook secret nor the proxy's credentials are printed.
impl fmt::Debug for ManagerConfig {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ManagerConfig")
            .field("host", &self.host)
            .field("port", &self.port)
            .field("max_agents", &self.max_agents)
            .field("state_file", &self.state_file)
            .field("spawn_config_dir", &self.spawn_config_dir)
            .field(
                "spawn_policy_webhook_secret",
                &!self.spawn_policy_webhook_secret.is_empty(),
            )
            .finish_non_exhaustive()
    }
}

impl ManagerConfig {
    /// Reads a JSON document over the defaults and validates the result.
    /// Unknown keys are ignored, as the reference's model ignores them.
    ///
    /// # Errors
    ///
    /// [`ConfigError`] when the document is oversized, malformed, or holds a
    /// value outside its field's range.
    pub fn from_json(data: &[u8]) -> Result<Self, ConfigError> {
        if data.len() > MAX_CONFIG_BYTES {
            return Err(ConfigError::TooLarge);
        }
        // The derived reader also takes a bare array of the fields in order.
        if data.trim_ascii_start().first() != Some(&b'{') {
            return Err(ConfigError::Parse("not a JSON object".to_owned()));
        }
        // The parser's message carries a position and an expected type. Its
        // "invalid value" form can quote the input, so only the position and
        // category are kept.
        let config: Self = serde_json::from_slice(data).map_err(|e| {
            ConfigError::Parse(format!(
                "{:?} error at line {} column {}",
                e.classify(),
                e.line(),
                e.column()
            ))
        })?;
        config.validate()?;
        Ok(config)
    }

    /// Applies `--host`, `--port` and `--log-level`; anything else is
    /// ignored, as the reference's entry point ignores it.
    ///
    /// # Errors
    ///
    /// [`ConfigError::Invalid`] when `--port` is invalid or `--log-level` lacks a value.
    pub fn apply_args<S: AsRef<str>>(&mut self, args: &[S]) -> Result<(), ConfigError> {
        let mut args = args.iter().map(AsRef::as_ref);
        while let Some(flag) = args.next() {
            if !matches!(flag, "--host" | "--port" | "--log-level") {
                continue;
            }
            let Some(value) = args.next() else {
                if flag == "--log-level" {
                    return Err(invalid("log_level", "requires a value"));
                }
                break;
            };
            match flag {
                "--host" => value.clone_into(&mut self.host),
                "--log-level" => value.clone_into(&mut self.log_level),
                _ => {
                    self.port = value
                        .parse()
                        .map_err(|_| invalid("port", "must be a number from 0 to 65535"))?;
                }
            }
        }
        Ok(())
    }

    /// Checks every field against its range.
    ///
    /// # Errors
    ///
    /// [`ConfigError::Invalid`] naming the first field out of range.
    pub fn validate(&self) -> Result<(), ConfigError> {
        let host = self.host.trim();
        if host.is_empty()
            || host.len() > 253
            || host.chars().any(|c| c.is_whitespace() || c.is_control())
        {
            return Err(invalid("host", "must be a host name or address"));
        }
        if self.max_agents > MAX_AGENTS_LIMIT {
            return Err(invalid("max_agents", "must be at most 10000"));
        }
        if !LOG_LEVELS.contains(&self.log_level.trim().to_ascii_lowercase().as_str()) {
            return Err(invalid("log_level", "must name a log level"));
        }
        for (field, path) in [
            ("state_file", &self.state_file),
            ("timeseries_dir", &self.timeseries_dir),
            ("log_dir", &self.log_dir),
            ("spawn_config_dir", &self.spawn_config_dir),
        ] {
            if path.contains('\0') {
                return Err(invalid(field, "must not contain a NUL byte"));
            }
        }
        for (field, value, max) in [
            (
                "heartbeat_timeout_s",
                self.heartbeat_timeout_s,
                MAX_INTERVAL_S,
            ),
            ("save_interval_s", self.save_interval_s, MAX_INTERVAL_S),
            (
                "auto_shutdown_grace_s",
                self.auto_shutdown_grace_s,
                MAX_INTERVAL_S,
            ),
            (
                "spawn_policy_webhook_timeout_s",
                self.spawn_policy_webhook_timeout_s,
                MAX_POLICY_WEBHOOK_TIMEOUT_S,
            ),
        ] {
            // Also false for NaN.
            if !(0.0..=max).contains(&value) {
                return Err(invalid(field, "must be a number of seconds within range"));
            }
        }
        for (field, value) in [
            ("health_check_interval_s", self.health_check_interval_s),
            ("timeseries_interval_s", self.timeseries_interval_s),
        ] {
            if value > 365 * 86_400 {
                return Err(invalid(field, "must be at most a year of seconds"));
            }
        }
        self.egress_proxy()?;
        if !is_env_name(&self.auth_token_env_var) {
            return Err(invalid("auth_token_env_var", "must be a variable name"));
        }
        if !self.auth_worker_token_env_var.is_empty()
            && !is_env_name(&self.auth_worker_token_env_var)
        {
            return Err(invalid(
                "auth_worker_token_env_var",
                "must be a variable name",
            ));
        }
        // An empty prefix matches every variable, which would hand workers
        // the manager's whole environment.
        if !is_env_name(&self.worker_env_prefix) {
            return Err(invalid(
                "worker_env_prefix",
                "must be a non-empty variable-name prefix",
            ));
        }
        Ok(())
    }

    /// The proxy of the webhook, if one is set.
    pub(super) fn egress_proxy(&self) -> Result<Option<EgressProxy>, ConfigError> {
        let read = self.egress_proxy_url.as_deref().map(EgressProxy::read_url);
        read.transpose()
            .map_err(|reason| invalid("egress_proxy_url", reason))
    }

    /// Configured features this port accepts but does not act on. The caller
    /// logs them rather than letting an operator believe a limit is in force.
    #[must_use]
    pub fn unsupported(&self) -> Vec<&'static str> {
        [
            (
                "worker_rlimit_nofile",
                self.worker_rlimit_nofile_soft > 0 || self.worker_rlimit_nofile_hard > 0,
            ),
            ("worker_rlimit_as_mb", self.worker_rlimit_as_mb > 0),
            ("worker_rlimit_cpu_s", self.worker_rlimit_cpu_s > 0),
            ("dashboard_html", !self.dashboard_html.is_empty()),
            ("static_dir", !self.static_dir.is_empty()),
        ]
        .into_iter()
        .filter_map(|(field, set)| set.then_some(field))
        .collect()
    }

    /// The variable holding the fleet worker token.
    pub(super) fn worker_token_var(&self) -> &str {
        if self.auth_worker_token_env_var.is_empty() {
            WORKER_TOKEN_ENV_VAR
        } else {
            &self.auth_worker_token_env_var
        }
    }
}

fn is_env_name(name: &str) -> bool {
    !name.starts_with(|c: char| c.is_ascii_digit())
        && !name.is_empty()
        && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
}

/// Where environment variables are read from.
#[derive(Clone, Default)]
pub enum Environment {
    /// The process environment.
    #[default]
    Process,
    /// A fixed set, for embedding and tests.
    Fixed(BTreeMap<String, String>),
}

/// Values may be tokens, so only the source is printed.
impl fmt::Debug for Environment {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Process => "Process",
            Self::Fixed(_) => "Fixed(..)",
        })
    }
}

impl Environment {
    /// The trimmed value of `name`, or an empty string when it is unset.
    #[must_use]
    pub fn get(&self, name: &str) -> String {
        match self {
            Self::Process => std::env::var(name).unwrap_or_default(),
            Self::Fixed(vars) => vars.get(name).cloned().unwrap_or_default(),
        }
        .trim()
        .to_owned()
    }

    /// Every variable whose name and value are Unicode.
    pub(super) fn vars(&self) -> BTreeMap<String, String> {
        match self {
            Self::Process => std::env::vars_os()
                .filter_map(|(k, v)| Some((k.into_string().ok()?, v.into_string().ok()?)))
                .collect(),
            Self::Fixed(vars) => vars.clone(),
        }
    }
}
