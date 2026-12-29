// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Sessions over real connectors: telnet to a listener of the test's own,
//! shells, and capture sockets.

#[cfg(unix)]
mod capture;
mod link;
mod props;
mod registry;
mod removal;
mod retry;

use std::net::IpAddr;
use std::sync::atomic::AtomicUsize;

use serde_json::json;
use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
use tokio::net::{TcpListener, TcpStream};

use super::*;
use crate::connectors::OutputEvent;
use crate::hub::{Clock as _, ManualClock, TermHubConfig};
use crate::recording::InMemoryStore;
use crate::server::{ServerCore, SessionLifecycle, WebhookOptions, WebhookRegistry};
use crate::session::Snapshot;
use crate::termsession::TransportSession;
use crate::transports::TransportError;

/// Longest any one step of a test may take.
const WAIT: Duration = Duration::from_secs(10);

async fn within<F: Future>(future: F) -> F::Output {
    tokio::time::timeout(WAIT, future).await.expect("in time")
}

/// Waits until `done`.
async fn eventually(what: &str, mut done: impl FnMut() -> bool) {
    let waiting = async {
        while !done() {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    };
    let waited = tokio::time::timeout(WAIT, waiting).await;
    assert!(waited.is_ok(), "never: {what}");
}

/// The same where time is paused, however long that takes.
async fn eventually_paused(mut done: impl FnMut() -> bool) {
    while !done() {
        tokio::time::sleep(Duration::from_millis(1)).await;
    }
}

#[allow(clippy::needless_pass_by_value)] // reads better at every call.
fn object(value: Value) -> Map<String, Value> {
    value.as_object().cloned().expect("an object")
}

/// A telnet host of the test's own.
struct Host {
    listener: TcpListener,
    port: u16,
}

impl Host {
    async fn new() -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
        let port = listener.local_addr().expect("address").port();
        Self { listener, port }
    }

    async fn accept(&self) -> TcpStream {
        within(self.listener.accept()).await.expect("accept").0
    }

    fn session(&self, id: &str) -> Map<String, Value> {
        object(json!({
            "session_id": id, "connector_type": "telnet",
            "connector_config": {"host": "127.0.0.1", "port": self.port},
        }))
    }
}

/// Reads from the session until `text` was typed, past any negotiation.
async fn typed(peer: &mut TcpStream, text: &str) {
    let mut seen = Vec::new();
    let reading = async {
        while !seen.windows(text.len()).any(|w| w == text.as_bytes()) {
            seen.push(peer.read_u8().await.expect("open"));
        }
    };
    within(reading).await;
}

/// Every name resolves to this address.
struct Fixed(IpAddr);

#[async_trait]
impl Resolver for Fixed {
    async fn resolve(&self, _host: &str) -> std::io::Result<Vec<IpAddr>> {
        Ok(vec![self.0])
    }
}

/// How a [`Fake`] behaves.
#[derive(Default)]
struct Behaviour {
    /// Starts wait for this many permits to be added.
    dial: Option<Arc<tokio::sync::Semaphore>>,
    /// Stops never end.
    hang_stop: bool,
    /// A failure reported after the connector stops.
    stop_error: Option<String>,
    /// Starts fail for good, with this.
    fail: Mutex<Option<String>>,
    /// Starts fail for want of the other side.
    away: AtomicBool,
    built: AtomicUsize,
    /// When each start began.
    tries: Mutex<Vec<tokio::time::Instant>>,
    /// Fakes that were started and not yet stopped, and the most there ever
    /// were of them.
    live: AtomicUsize,
    most: AtomicUsize,
    modes: Mutex<Vec<String>>,
}

/// A connector with nothing behind it.
struct Fake {
    behaviour: Arc<Behaviour>,
    connected: AtomicBool,
}

#[async_trait]
impl Connector for Fake {
    async fn start(&self) -> Result<(), ConnectorError> {
        lock(&self.behaviour.tries).push(tokio::time::Instant::now());
        if let Some(dial) = &self.behaviour.dial {
            dial.acquire().await.expect("open").forget();
        }
        if self.behaviour.away.load(Ordering::SeqCst) {
            return Err(TransportError::ConnectTimeout {
                target: "elsewhere:23".to_owned(),
                timeout: Duration::ZERO,
            }
            .into());
        }
        if let Some(error) = lock(&self.behaviour.fail).clone() {
            return Err(ConnectorError::InvalidConfig(error));
        }
        if !self.connected.swap(true, Ordering::SeqCst) {
            let live = self.behaviour.live.fetch_add(1, Ordering::SeqCst);
            self.behaviour.most.fetch_max(live + 1, Ordering::SeqCst);
        }
        Ok(())
    }

    async fn stop(&self) -> Result<(), ConnectorError> {
        if self.behaviour.hang_stop {
            std::future::pending::<()>().await;
        }
        if self.connected.swap(false, Ordering::SeqCst) {
            self.behaviour.live.fetch_sub(1, Ordering::SeqCst);
        }
        if let Some(error) = &self.behaviour.stop_error {
            return Err(ConnectorError::InvalidConfig(error.clone()));
        }
        Ok(())
    }

    fn is_connected(&self) -> bool {
        self.connected.load(Ordering::SeqCst)
    }

    async fn handle_input(&self, _data: &str) -> Result<(), ConnectorError> {
        Ok(())
    }

    fn handle_control(&self, _action: &str) {}

    fn set_mode(&self, mode: &str) -> Result<(), ConnectorError> {
        lock(&self.behaviour.modes).push(mode.to_owned());
        Ok(())
    }

    fn clear(&self) {}

    fn snapshot(&self) -> Snapshot {
        Snapshot::default()
    }

    fn analysis(&self) -> String {
        "fake".to_owned()
    }

    fn events(&self) -> Vec<OutputEvent> {
        Vec::new()
    }

    fn session(&self) -> Option<Arc<TransportSession>> {
        None
    }
}

fn faked(behaviour: &Arc<Behaviour>) -> BuildFn {
    let behaviour = Arc::clone(behaviour);
    Arc::new(move |_, _| {
        behaviour.built.fetch_add(1, Ordering::SeqCst);
        Ok(Arc::new(Fake {
            behaviour: Arc::clone(&behaviour),
            connected: AtomicBool::new(false),
        }))
    })
}

fn config() -> UtermServerConfig {
    let mut config = UtermServerConfig::default();
    config.sessions.clear();
    config
}

/// Sessions with everything they need, and what the test may look at.
struct Rig {
    sessions: HostedSessions,
    hub: TermHub,
    store: Arc<InMemoryStore>,
    clock: Arc<ManualClock>,
    webhooks: Arc<WebhookRegistry>,
}

/// What a test sets up differently.
#[derive(Default)]
struct Setup {
    build: Option<BuildFn>,
    capture_state: Option<Arc<CaptureStateStore>>,
    tunnels: Option<Arc<dyn tunnel::Store>>,
    /// Instead of the manual clock.
    clock: Option<SharedClock>,
}

fn rig_with(config: &UtermServerConfig, setup: Setup) -> Rig {
    let clock = Arc::new(ManualClock::new(1_700_000_000.0));
    let this = Arc::new(OnceLock::new());
    let hook = HostedSessions::removal_hook(&this);
    let core = ServerCore::new(
        config,
        Arc::<ManualClock>::clone(&clock),
        |hub: &mut TermHubConfig| hub.on_worker_empty = Some(hook),
    )
    .expect("a hub");
    let store = Arc::new(InMemoryStore::new());
    let webhooks = WebhookOptions {
        allow_loopback: true,
        ..WebhookOptions::default()
    };
    let webhooks = Arc::new(WebhookRegistry::new(core.hub.clone(), webhooks));
    let parts = SessionParts {
        hub: core.hub.clone(),
        clock: setup
            .clock
            .unwrap_or_else(|| Arc::<ManualClock>::clone(&clock)),
        recording: Arc::<InMemoryStore>::clone(&store),
        detector: None,
        capture_state: setup.capture_state,
        tunnels: setup.tunnels,
        webhooks: Some(Arc::<WebhookRegistry>::clone(&webhooks)),
    };
    let build = setup.build.unwrap_or_else(|| {
        Arc::new(|definition, settings| {
            let id = &definition.session_id;
            connectors::build(id, id, &definition.connector_type, settings).map(Arc::from)
        })
    });
    let public = Arc::new(Fixed("8.8.8.8".parse().expect("an address")));
    let sessions = HostedSessions::with_seams(config, parts, build, public).expect("sessions");
    let _ = this.set(sessions.downgrade());
    Rig {
        sessions,
        hub: core.hub,
        store,
        clock,
        webhooks,
    }
}

fn rig() -> Rig {
    rig_with(&config(), Setup::default())
}

fn fake_rig(behaviour: &Arc<Behaviour>) -> Rig {
    let build = Some(faked(behaviour));
    let setup = Setup {
        build,
        ..Setup::default()
    };
    rig_with(&config(), setup)
}

/// What a session's runtime decides of its status, as the corpus has it.
fn wire(status: &SessionStatus) -> Value {
    json!({
        "lifecycle_state": status.lifecycle_state, "connected": status.connected,
        "last_error": status.last_error, "stopped_at_set": status.stopped_at.is_some(),
    })
}

impl Rig {
    /// Waits until the session is in `state`.
    async fn settles(&self, id: &str, state: SessionLifecycle) -> SessionStatus {
        within(async {
            loop {
                let status = self.status(id).await;
                if status.lifecycle_state == state {
                    return status;
                }
                tokio::time::sleep(Duration::from_millis(1)).await;
            }
        })
        .await
    }

    /// The session once its first try is over, if it is being started.
    async fn tried(&self, id: &str) -> RegistryResult<SessionStatus> {
        let entry = self.sessions.inner.find(id)?;
        within(async {
            while entry.with(|state| state.lifecycle) == SessionLifecycle::Starting {
                tokio::time::sleep(Duration::from_millis(1)).await;
            }
        })
        .await;
        self.sessions.status(id).await
    }

    async fn start(&self, id: &str) -> RegistryResult<SessionStatus> {
        self.sessions.start(id).await?;
        self.tried(id).await
    }

    async fn restart(&self, id: &str) -> RegistryResult<SessionStatus> {
        self.sessions.restart(id).await?;
        self.tried(id).await
    }

    /// Creates a session, and waits for its first try if it starts at once.
    async fn create(&self, value: Value) -> SessionStatus {
        let made = within(self.sessions.create(object(value))).await;
        let made = made.expect("created");
        self.tried(&made.session_id).await.expect("there")
    }

    async fn status(&self, id: &str) -> SessionStatus {
        self.sessions.status(id).await.expect("a session")
    }

    async fn screen(&self, id: &str) -> String {
        let snapshot = self.sessions.last_snapshot(id).await.expect("a session");
        let screen = snapshot.and_then(|s| Some(s.get("screen")?.as_str()?.to_owned()));
        screen.unwrap_or_default()
    }

    async fn shows(&self, id: &str, text: &str) {
        let showing = async {
            while !self.screen(id).await.contains(text) {
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        };
        let shown = tokio::time::timeout(WAIT, showing).await;
        assert!(shown.is_ok(), "never shown: {text}");
    }
}
