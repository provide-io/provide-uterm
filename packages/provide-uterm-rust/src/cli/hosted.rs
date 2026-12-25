// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! The hosted server, put together from its configuration. Go
//! `buildServerFromConfig` and `LiveServer`; reference
//! `server/app/factory.py`.

use std::future::Future;
use std::net::{Ipv4Addr, Ipv6Addr, SocketAddr};
use std::path::PathBuf;
use std::sync::{Arc, OnceLock};
use std::time::Duration;

use tokio::net::TcpListener;
use tokio::task::JoinSet;

use super::sessions::{HostedSessions, SessionParts};
use super::{build_authenticator, CliError};
use crate::annotation::PatternDetector;
use crate::capturestate::{capture_state_from_config, CaptureStateStore, PRUNE_INTERVAL_S};
use crate::controlplane::{bootstrap, Backend, Config as PlaneConfig, Engine};
use crate::graphical::ControlPlaneRegistry;
use crate::hub::{new_real_clock, InMemoryResumeStore, SharedClock};
use crate::recording::{InMemoryStore, LocalFileStore, NullStore, Store};
use crate::server::{
    Server, ServerBuilder, ServerCore, SessionRegistry, WebhookOptions, WebhookRecordingStore,
    WebhookRegistry,
};
use crate::serverauth::{ApiKeyStore, DevIdpOptions};
use crate::serverconfig::{
    ControlPlaneBackend, FileProfileStore, RecordingConfig, RecordingStoreType, Secret,
    UtermServerConfig,
};
use crate::tunnel::MemStore;

const LOGGER: &str = "uterm.cli.server";

/// How long a browser that lost its connection may take up where it was, in
/// seconds.
const RESUME_TTL_S: f64 = 300.0;

/// How often [`HostedServer::wait_ready`] looks.
const READY_POLL: Duration = Duration::from_millis(10);

/// What the configuration does not say, or is not to decide.
#[derive(Debug, Clone, Default)]
pub struct HostedOptions {
    /// The host to bind instead of the configured one.
    pub host: Option<String>,
    /// The port to bind instead of the configured one; 0 picks a free one.
    pub port: Option<u16>,
    /// The auth mode instead of the configured one.
    pub auth_mode: Option<String>,
    /// Where the built browser UI is.
    pub frontend_dir: Option<PathBuf>,
    /// Where `dev_token` mode writes its token instead of the usual place.
    pub dev_token_path: Option<PathBuf>,
}

/// A server that listens and is ready to [`serve`](Self::serve).
///
/// The socket is bound first, for a port of 0 becomes a number only then, and
/// the server's own URL contains it.
pub struct HostedServer {
    listener: TcpListener,
    address: SocketAddr,
    auth_mode: String,
    token: Option<Secret>,
    server: Server,
    sessions: HostedSessions,
    engine: Arc<dyn Engine>,
    capture_state: Option<Arc<CaptureStateStore>>,
    reap: Reap,
    clock: SharedClock,
}

impl std::fmt::Debug for HostedServer {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("HostedServer")
            .field("address", &self.address)
            .finish_non_exhaustive()
    }
}

/// When the control plane drops its expired rows.
#[derive(Clone, Copy)]
struct Reap {
    every_s: f64,
    retention_s: u32,
}

fn failed(error: impl std::fmt::Display) -> CliError {
    CliError::Failed(error.to_string())
}

fn warn(message: &str) {
    provide_telemetry::get_logger(Some(LOGGER)).warn(message);
}

/// `host` as it stands in an address or a URL.
fn bracketed(host: &str) -> String {
    if host.contains(':') && !host.starts_with('[') {
        format!("[{host}]")
    } else {
        host.to_owned()
    }
}

/// How a session of this server reaches it: over the very socket it listens
/// on, wherever `public_base_url` leads.
fn own_url(address: SocketAddr) -> String {
    let mut address = address;
    if address.ip().is_unspecified() {
        address.set_ip(if address.is_ipv4() {
            Ipv4Addr::LOCALHOST.into()
        } else {
            Ipv6Addr::LOCALHOST.into()
        });
    }
    format!("http://{address}")
}

/// Applies the overrides, and what binding has decided, to the configuration.
/// The public URL follows an address that is not the configured one, and keeps
/// its scheme.
fn settle_address(config: &mut UtermServerConfig, options: &HostedOptions, port: u16) {
    let bind = &mut config.server;
    let moved = options.host.is_some() || options.port.is_some() || bind.port != port;
    if let Some(host) = &options.host {
        bind.host.clone_from(host);
    }
    bind.port = port;
    if moved {
        let secure = bind.public_base_url.starts_with("https://");
        let scheme = if secure { "https" } else { "http" };
        bind.public_base_url = format!("{scheme}://{}:{port}", bracketed(&bind.host));
    }
}

/// Where recordings go.
fn recording_store(config: &RecordingConfig) -> Result<Arc<dyn Store>, CliError> {
    let url = config.webhook_url.as_ref().filter(|url| !url.is_empty());
    Ok(match config.store_type {
        RecordingStoreType::Memory => Arc::new(InMemoryStore::new()),
        RecordingStoreType::Null => Arc::new(NullStore),
        RecordingStoreType::Webhook if url.is_some() => {
            let store = WebhookRecordingStore::from_config(config).map_err(failed)?;
            Arc::new(store.ok_or_else(|| failed("recording.webhook_url is not there"))?)
        }
        RecordingStoreType::Local | RecordingStoreType::Webhook => {
            Arc::new(LocalFileStore::new(&config.directory))
        }
    })
}

/// Says what is configured and not there, instead of ignoring it.
fn warn_of_what_is_missing(config: &UtermServerConfig) {
    let pam = config.pam.notify_socket.as_ref();
    // SEAMS: `server`'s platform routes bring both.
    if pam.is_some_and(|path| !path.is_empty()) {
        warn("pam_integration_unavailable");
    }
    if config.graphical_targets.iter().any(|target| target.enabled) {
        warn("graphical_target_seeding_unavailable");
    }
}

fn open_control_plane(config: &UtermServerConfig) -> Result<Arc<dyn Engine>, CliError> {
    let url = config.control_plane.database_url.as_ref();
    let plane = PlaneConfig {
        backend: match config.control_plane.backend {
            ControlPlaneBackend::Memory => Backend::Memory,
            ControlPlaneBackend::Sqlite => Backend::Sqlite,
        },
        database_url: url.map(|url| url.expose().to_owned()).unwrap_or_default(),
        ..PlaneConfig::default()
    };
    let engine = bootstrap::new(plane.normalized());
    engine.open().map_err(failed)?;
    if let Err(error) = engine.migrate() {
        let _ = engine.close();
        return Err(failed(error));
    }
    Ok(engine)
}

impl HostedServer {
    /// Binds the address and puts the server together. PAM capture sessions
    /// that outlived the last server are back; nothing is started yet.
    ///
    /// # Errors
    ///
    /// When the address cannot be bound, the configuration is refused, or one
    /// of the stores cannot be opened.
    pub async fn start(
        config: UtermServerConfig,
        options: HostedOptions,
    ) -> Result<Self, CliError> {
        let host = options.host.as_ref().unwrap_or(&config.server.host);
        let port = options.port.unwrap_or(config.server.port);
        let wanted = format!("{}:{port}", bracketed(host));
        let cannot_listen = |source| CliError::Listen {
            address: wanted.clone(),
            source,
        };
        let listener = TcpListener::bind(&wanted).await.map_err(cannot_listen)?;
        let address = listener.local_addr().map_err(cannot_listen)?;
        // Reads and writes files, and opens the database.
        let assembled = tokio::task::spawn_blocking(move || {
            Self::assemble(config, &options, listener, address)
        });
        let (server, pam) = assembled.await.map_err(failed)??;
        server.sessions.restore_capture_sessions(&pam).await;
        Ok(server)
    }

    fn assemble(
        mut config: UtermServerConfig,
        options: &HostedOptions,
        listener: TcpListener,
        address: SocketAddr,
    ) -> Result<(Self, crate::serverconfig::PamConfig), CliError> {
        settle_address(&mut config, options, address.port());
        if let Some(mode) = &options.auth_mode {
            config.auth.mode.clone_from(mode);
        }
        warn_of_what_is_missing(&config);
        let clock = new_real_clock();
        // Validation rewrites it.
        let declared_mode = config.auth.mode.clone();
        let api_keys = config
            .auth
            .api_keys_enabled
            .then(|| Arc::new(ApiKeyStore::new(Arc::clone(&clock))));
        let dev_idp = DevIdpOptions {
            token_path: options.dev_token_path.clone(),
            ..DevIdpOptions::default()
        };
        let (identity, token) = build_authenticator(
            &mut config,
            api_keys.clone(),
            &dev_idp,
            Arc::clone(&clock),
            None,
        )
        .map_err(failed)?;

        // The hub comes before the sessions, which it tells of their browsers.
        let removal = Arc::new(OnceLock::new());
        let core = ServerCore::new(&config, Arc::clone(&clock), |hub| {
            hub.resume_store = Some(Arc::new(InMemoryResumeStore::new(Arc::clone(&clock))));
            hub.resume_ttl_s = RESUME_TTL_S;
            hub.on_worker_empty = Some(HostedSessions::removal_hook(&removal));
        })
        .map_err(failed)?;
        let recording = recording_store(&config.recording)?;
        let capture_state = capture_state_from_config(&config.session_persistence, clock.clone())
            .map_err(failed)?
            .map(Arc::new);
        let tunnels = Arc::new(MemStore::new());
        let sessions = HostedSessions::new(
            &config,
            SessionParts {
                hub: core.hub.clone(),
                clock: Arc::clone(&clock),
                recording: Arc::clone(&recording),
                detector: Some(PatternDetector::default()),
                capture_state: capture_state.clone(),
                tunnels: Some(Arc::<MemStore>::clone(&tunnels)),
            },
        )
        .map_err(failed)?;
        let _ = removal.set(sessions.downgrade());
        let worker_token = config.auth.worker_bearer_token.as_ref();
        let worker_token = worker_token.map(|token| token.expose().to_owned());
        sessions.attach_to(own_url(address), worker_token);

        // Last of what can fail, as it is what has to be closed.
        let engine = open_control_plane(&config)?;
        let profiles = FileProfileStore::new(&config.profiles.directory, Arc::clone(&clock));
        let (pam, auth_mode) = (config.pam.clone(), config.auth.mode.clone());
        let plane = &config.control_plane;
        #[allow(clippy::cast_precision_loss)] // seconds between two sweeps.
        let reap = Reap {
            every_s: plane.reap_interval_s as f64,
            retention_s: u32::try_from(plane.reap_retention_s).unwrap_or(u32::MAX),
        };
        let registry: Arc<dyn SessionRegistry> = Arc::new(sessions.clone());
        let starting = sessions.clone();
        let shares = Arc::<MemStore>::clone(&tunnels);
        let options_for_webhooks = WebhookOptions::for_server(&config, &core, shares);
        let webhooks = WebhookRegistry::new(core.hub.clone(), options_for_webhooks);
        let mut builder = ServerBuilder::new(config, core, registry)
            .webhooks(Arc::new(webhooks))
            .declared_auth_mode(declared_mode)
            .identity(identity)
            .tunnels(tunnels)
            .graphical(Arc::new(ControlPlaneRegistry::new(Arc::clone(&engine))))
            .profiles(Arc::new(profiles))
            .recording(recording)
            .control_plane(Arc::clone(&engine))
            // Every way of starting this server serves it, so none can forget.
            .on_started(Arc::new(move |_| {
                let sessions = starting.clone();
                Box::pin(async move { sessions.start_auto_start().await })
            }));
        if let Some(keys) = api_keys {
            builder = builder.api_keys(keys);
        }
        if let Some(store) = &capture_state {
            builder = builder.capture_state(Arc::clone(store));
        }
        if let Some(directory) = &options.frontend_dir {
            builder = builder.frontend_dir(directory.clone());
        }
        let server = Self {
            listener,
            address,
            auth_mode,
            token,
            server: builder.build(),
            sessions,
            engine,
            capture_state,
            reap,
            clock,
        };
        Ok((server, pam))
    }

    /// The origin clients on this machine use.
    #[must_use]
    pub fn base_url(&self) -> String {
        own_url(self.address)
    }

    /// The token `dev_token` mode has issued, if that is the mode.
    #[must_use]
    pub fn token(&self) -> Option<&Secret> {
        self.token.as_ref()
    }

    /// The auth mode in effect: `dev_token` has become `jwt`.
    #[must_use]
    pub fn auth_mode(&self) -> &str {
        &self.auth_mode
    }

    /// The sessions, for as long as the server runs.
    #[must_use]
    pub fn sessions(&self) -> &HostedSessions {
        &self.sessions
    }

    /// Serves until `stop` ends. Then, once nothing is served any more, the
    /// sessions stop, their recordings are written, and the database closes.
    ///
    /// # Errors
    ///
    /// When the database does not close cleanly.
    pub async fn serve(self, stop: impl Future<Output = ()>) -> Result<(), CliError> {
        let mut housekeeping = JoinSet::new();
        if let Some(store) = self.capture_state {
            housekeeping.spawn(store.prune_loop(PRUNE_INTERVAL_S));
        }
        let (engine, clock) = (Arc::clone(&self.engine), self.clock);
        housekeeping.spawn(reap_loop(engine, clock, self.reap));
        self.server.serve(self.listener, stop).await;
        housekeeping.shutdown().await;
        self.sessions.shutdown().await;
        let engine = self.engine;
        let closed = tokio::task::spawn_blocking(move || engine.close());
        closed.await.map_err(failed)?.map_err(failed)
    }
}

/// Waits until every session that starts with the server is attached to it:
/// a client that comes earlier finds a session nobody can hijack.
pub async fn wait_ready(sessions: &HostedSessions) {
    while !sessions.workers_attached() {
        tokio::time::sleep(READY_POLL).await;
    }
}

/// Drops the control plane's expired rows now and then.
async fn reap_loop(engine: Arc<dyn Engine>, clock: SharedClock, reap: Reap) {
    loop {
        clock.sleep(reap.every_s).await;
        let (engine, now) = (Arc::clone(&engine), clock.wall());
        let reaped = tokio::task::spawn_blocking(move || engine.reap(now, reap.retention_s));
        match reaped.await {
            Ok(Ok(_)) => {}
            Ok(Err(error)) => warn(&format!("control_plane_reap_failed error={error}")),
            Err(_) => return,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn settled(public: &str, options: &HostedOptions, port: u16) -> (String, String) {
        let mut config = UtermServerConfig::default();
        config.server.host = "10.0.0.1".to_owned();
        config.server.port = 8000;
        config.server.public_base_url = public.to_owned();
        settle_address(&mut config, options, port);
        let bind = config.server;
        assert_eq!(bind.port, port);
        (bind.host, bind.public_base_url)
    }

    #[test]
    fn the_public_url_follows_an_address_that_is_overridden() {
        let options = |host: Option<&str>, port| HostedOptions {
            host: host.map(str::to_owned),
            port,
            ..HostedOptions::default()
        };
        let kept = "https://term.example.org";
        for (public, given, port, host, want) in [
            (kept, options(None, None), 8000, "10.0.0.1", kept),
            (
                kept,
                options(None, Some(9000)),
                9000,
                "10.0.0.1",
                "https://10.0.0.1:9000",
            ),
            (
                "http://old:1",
                options(Some("0.0.0.0"), None),
                8000,
                "0.0.0.0",
                "http://0.0.0.0:8000",
            ),
            // The system has picked it.
            (
                "http://old:0",
                options(None, None),
                5555,
                "10.0.0.1",
                "http://10.0.0.1:5555",
            ),
            (
                "http://old:1",
                options(Some("::1"), Some(0)),
                5555,
                "::1",
                "http://[::1]:5555",
            ),
        ] {
            let got = settled(public, &given, port);
            assert_eq!(got, (host.to_owned(), want.to_owned()));
        }
    }

    #[test]
    fn a_session_dials_the_socket_and_not_the_wildcard() {
        for (address, want) in [
            ("0.0.0.0:7", "http://127.0.0.1:7"),
            ("[::]:7", "http://[::1]:7"),
            ("10.1.2.3:7", "http://10.1.2.3:7"),
        ] {
            assert_eq!(own_url(address.parse().expect("an address")), want);
        }
    }

    #[test]
    fn recordings_go_where_the_configuration_says() {
        let dir = tempfile::tempdir().expect("a directory");
        let mut config = RecordingConfig {
            directory: dir.path().to_owned(),
            ..RecordingConfig::default()
        };
        let mut exists = |store_type, url: Option<&str>| {
            config.store_type = store_type;
            config.webhook_url = url.map(str::to_owned);
            let store = recording_store(&config)?;
            store
                .start_session("a", &serde_json::Map::new())
                .expect("started");
            Ok::<_, CliError>(store.recording_meta("a").expect("meta").exists)
        };
        assert!(!exists(RecordingStoreType::Null, None).expect("a store"));
        assert!(exists(RecordingStoreType::Memory, None).expect("a store"));
        assert!(exists(RecordingStoreType::Local, None).expect("a store"));
        // Without a URL it is the files.
        assert!(exists(RecordingStoreType::Webhook, Some("")).expect("a store"));
        // With one, none is written here.
        assert!(!exists(RecordingStoreType::Webhook, Some("https://127.0.0.1")).expect("a store"));
    }
}
