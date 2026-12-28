// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! The SSH side of the gateway: who may come in, and the terminal they bring.
//!
//! A public key is the only way in, and the server says whether it is one. What
//! a visitor then sees is in `visit`.

use std::borrow::Cow;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::fmt;
use std::future::Future;
use std::io;
use std::path::Path;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::Arc;
use std::time::Duration;

use provide_telemetry::get_logger;
use russh::keys::{Algorithm, PublicKey};
use russh::server::{self, Auth, ChannelOpenHandle, Msg, PublicKeyOffer, VerifiedPublicKey};
use russh::{
    Channel, ChannelId, ChannelMsg, ChannelReadHalf, ChannelWriteHalf, Disconnect, MethodKind,
    MethodSet, Preferred, Pty, SshId,
};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::{mpsc, oneshot};
use tokio::task::JoinSet;
use tokio::time::Instant;

use super::doorway::{Caller, Doorway};
use super::iac::derive_colormode;
use super::pump::{ClientReader, ClientWriter};
use super::server_client::{GatewayServerError, Refusal, ServerClient, Visitor};
use super::visit::{visit, Pace, Terminal};
use super::{bind, serve, GatewayError, GatewayKeys, LOGGER};
use crate::colors::ColorMode;
use crate::defaults::SERVER_HOST;
use crate::hub::RealClock;
use crate::serverauth::ssh_key_text::{fingerprint, parse_public_key};

const SERVER_ID: &str = "SSH-2.0-provide-uterm";
const MAX_KEYS_TRIED: usize = 6;
/// Refusals before the library ends a connection. Every key may be refused, a
/// client asks once without any, and one that is refused is not asked about
/// again; [`MAX_KEYS_TRIED`] is what counts.
const MAX_REFUSALS: usize = 4 * MAX_KEYS_TRIED;
const LOGIN_TIMEOUT: Duration = Duration::from_secs(30);
const MAX_SHELLS: usize = 10;
/// Finds clients that vanished without a word.
const KEEPALIVE: Duration = Duration::from_secs(30);
/// How long the end of a shell or a connection may take.
const FAREWELL_TIMEOUT: Duration = Duration::from_secs(5);
/// How much typing is kept for a server that does not take it yet.
const WINDOW_BYTES: u32 = 64 * 1024;
const MAX_PACKET_BYTES: u32 = 32 * 1024;
/// Longest description of a terminal that is looked at.
const MAX_NAME_BYTES: usize = 256;
/// What a connection may send of its environment: so many variables, and so
/// many bytes of names and values.
const MAX_ENVIRONMENT_VARIABLES: usize = 32;
const MAX_ENVIRONMENT_BYTES: usize = 1024;
const TOO_MANY_KEYS: &str = "Too many authentication failures";

/// What a gateway allows. Other than the default in tests alone.
#[derive(Debug, Clone)]
struct Rules {
    login_timeout: Duration,
    max_shells: usize,
    doorway: Doorway,
    pace: Pace,
}

impl Default for Rules {
    fn default() -> Self {
        Self {
            login_timeout: LOGIN_TIMEOUT,
            max_shells: MAX_SHELLS,
            doorway: Doorway::default(),
            pace: Pace::default(),
        }
    }
}

fn fingerprint_of(key: &russh::keys::PrivateKey) -> String {
    key.fingerprint(russh::keys::HashAlg::Sha256).to_string()
}

/// Lets people log in to a server with `ssh`: whoever holds a key that is
/// registered there gets to their sessions.
///
/// The design is `docs/decisions/ard-ssh-gateway-login.md`.
#[derive(Clone)]
pub struct SshGateway {
    shared: Arc<Shared>,
}

struct Shared {
    server: ServerClient,
    config: Arc<server::Config>,
    rules: Rules,
}

impl fmt::Debug for SshGateway {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SshGateway")
            .field("server", &self.shared.server.url())
            .finish_non_exhaustive()
    }
}

impl SshGateway {
    /// The gateway `id` in front of the server at `url`, whose certificate is
    /// checked against the authority in the file `ca` alone if there is one.
    ///
    /// # Errors
    ///
    /// When no server takes the id, or the server cannot be asked safely.
    pub fn new(
        url: &str,
        id: &str,
        keys: GatewayKeys,
        ca: Option<&Path>,
    ) -> Result<Self, GatewayServerError> {
        let clock = Arc::new(RealClock::new());
        let server = ServerClient::new(url, id, keys.signer, ca, clock)?;
        Ok(Self::with_rules(server, keys.host_key, Rules::default()))
    }

    fn with_rules(server: ServerClient, host_key: russh::keys::PrivateKey, rules: Rules) -> Self {
        let config = Arc::new(config(host_key, rules.max_shells));
        let shared = Arc::new(Shared {
            server,
            config,
            rules,
        });
        Self { shared }
    }

    /// The address of the server, as it is asked.
    #[must_use]
    pub fn server_url(&self) -> &str {
        self.shared.server.url()
    }

    /// Whether the server has an SSH login, by asking it about a key that nobody
    /// logs in with. One that does not answer may do so later, and counts as one
    /// that has it.
    pub async fn has_ssh_login(&self) -> bool {
        // There is one: see `config`.
        let host_key = self.shared.config.keys.first();
        let itself = Visitor {
            fingerprint: host_key.map(fingerprint_of).unwrap_or_default(),
            address: SERVER_HOST.to_owned(),
        };
        self.shared.server.is_known(&itself).await != Err(Refusal::NoSshLogin)
    }

    /// Listens on `host` and `port`; port 0 picks a free one.
    ///
    /// # Errors
    ///
    /// When the address cannot be listened on.
    pub async fn listen(&self, host: &str, port: u16) -> Result<TcpListener, GatewayError> {
        bind("SSH", host, port, true).await
    }

    /// Lets people in until `shutdown` completes, which ends every visit.
    ///
    /// # Errors
    ///
    /// When the listener keeps failing.
    pub async fn serve(
        &self,
        listener: TcpListener,
        shutdown: impl Future<Output = ()>,
    ) -> Result<(), GatewayError> {
        let doorway = &self.shared.rules.doorway;
        serve(
            listener,
            |ip| doorway.come(ip),
            shutdown,
            |stream, caller| Arc::clone(&self.shared).handle(stream, caller),
        )
        .await
    }
}

fn config(host_key: russh::keys::PrivateKey, max_shells: usize) -> server::Config {
    let mut methods = MethodSet::empty();
    methods.push(MethodKind::PublicKey);
    let mut preferred = Preferred::DEFAULT;
    preferred.key.to_mut().retain(|a| !is_sha1(a));

    let mut config = server::Config::default();
    config.server_id = SshId::Standard(Cow::Borrowed(SERVER_ID));
    config.methods = methods;
    // The server is asked about each key, which hides nothing by its time.
    config.auth_rejection_time = Duration::ZERO;
    config.auth_rejection_time_initial = Some(Duration::ZERO);
    config.keys = vec![host_key];
    config.window_size = WINDOW_BYTES;
    config.maximum_packet_size = MAX_PACKET_BYTES;
    config.max_channels = max_shells;
    config.preferred = preferred;
    config.max_auth_attempts = MAX_REFUSALS;
    config.inactivity_timeout = None;
    config.keepalive_interval = Some(KEEPALIVE);
    config
}

/// `ssh-rsa`, which is RSA with SHA-1.
fn is_sha1(algorithm: &Algorithm) -> bool {
    matches!(algorithm, Algorithm::Rsa { hash: None })
}

/// Who logged in, and the session they named.
#[derive(Debug, Clone)]
struct Guest {
    visitor: Visitor,
    wanted: String,
}

/// What a connection's handler tells the task that looks after it.
enum News {
    /// Somebody proved to hold a key that is known.
    LoggedIn,
    /// A logged-in visitor opened a channel.
    Opened(Channel<Msg>, Guest),
    /// The client is to be told this and sent away.
    Farewell(&'static str, oneshot::Sender<()>),
}

impl Shared {
    async fn handle(self: Arc<Self>, stream: TcpStream, mut caller: Caller) {
        let log = |message: &str| get_logger(Some(LOGGER)).debug(message);
        let (news, mut told) = mpsc::channel(self.rules.max_shells);
        let handler = Handler {
            shared: Arc::clone(&self),
            news,
            address: caller.address(),
            known: HashMap::new(),
            guest: None,
            started: HashSet::new(),
            environment: Allowance::default(),
        };
        let deadline = Instant::now() + self.rules.login_timeout;
        let start = server::start_stream(Arc::clone(&self.config), stream, handler);
        let (handle, connection) = match tokio::time::timeout_at(deadline, start).await {
            Ok(Ok(started)) => started,
            Ok(Err(_)) => return log("ssh_connection_failed"),
            Err(_) => return log("ssh_connection timed out"),
        };
        tokio::pin!(connection);
        let mut waits = true;
        let mut shells = JoinSet::new();
        loop {
            tokio::select! {
                ended = &mut connection => {
                    if ended.is_err() {
                        log("ssh_connection_failed");
                    }
                    break;
                }
                Some(news) = told.recv() => match news {
                    News::LoggedIn => {
                        waits = false;
                        caller.logged_in();
                    }
                    News::Opened(channel, guest) => {
                        shells.spawn(Arc::clone(&self).shell(handle.clone(), channel, guest));
                    }
                    News::Farewell(text, sent) => {
                        let reason = Disconnect::NoMoreAuthMethodsAvailable;
                        let goodbye = handle.disconnect(reason, text.to_owned(), String::new());
                        let _ = goodbye.await;
                        let _ = sent.send(());
                    }
                },
                Some(_) = shells.join_next() => {}
                () = tokio::time::sleep_until(deadline), if waits => {
                    return log("ssh_connection without a login");
                }
            }
        }
        // The visits saw the connection end; let them tell the server.
        let ended = async { while shells.join_next().await.is_some() {} };
        let _ = tokio::time::timeout(FAREWELL_TIMEOUT, ended).await;
    }

    async fn shell(self: Arc<Self>, handle: server::Handle, channel: Channel<Msg>, guest: Guest) {
        let id = channel.id();
        let (mut reader, writer) = channel.split();
        let rows = Arc::default();
        let asked = wait_for_shell(&mut reader, &rows);
        let asked = tokio::time::timeout(self.rules.login_timeout, asked).await;
        let status = if let Ok(Some(color_mode)) = asked {
            let terminal = Terminal {
                reader: ChannelReader {
                    reader,
                    rows: Arc::clone(&rows),
                },
                writer: ChannelWriter(writer),
                rows,
                color_mode,
            };
            let Guest { visitor, wanted } = &guest;
            visit(&self.server, visitor, wanted, terminal, self.rules.pace).await
        } else {
            1
        };
        let farewell = async {
            // Each fails only once the connection is gone.
            let _ = handle.exit_status_request(id, status).await;
            let _ = handle.eof(id).await;
            let _ = handle.close(id).await;
        };
        let _ = tokio::time::timeout(FAREWELL_TIMEOUT, farewell).await;
    }
}

/// Collects what the client says about its terminal until it asks for a shell,
/// and returns the colours it has. `None` when it leaves instead.
async fn wait_for_shell(reader: &mut ChannelReadHalf, rows: &AtomicU32) -> Option<ColorMode> {
    let mut term_type = String::new();
    let mut env = BTreeMap::new();
    loop {
        match reader.wait().await? {
            ChannelMsg::RequestPty {
                term, row_height, ..
            } => {
                rows.store(row_height, Ordering::Relaxed);
                if term.len() <= MAX_NAME_BYTES {
                    term_type = term;
                }
            }
            ChannelMsg::WindowChange { row_height, .. } => {
                rows.store(row_height, Ordering::Relaxed);
            }
            ChannelMsg::SetEnv {
                variable_name,
                variable_value,
                ..
            } if is_wanted(&variable_name) && variable_value.len() <= MAX_NAME_BYTES => {
                env.insert(variable_name, variable_value);
            }
            ChannelMsg::RequestShell { .. } => {
                let mode = derive_colormode(&term_type, &env);
                return Some(mode.unwrap_or(ColorMode::Passthrough));
            }
            ChannelMsg::Eof | ChannelMsg::Close => return None,
            _ => {}
        }
    }
}

/// The one variable of the environment that says anything here.
fn is_wanted(name: &str) -> bool {
    name == "COLORTERM"
}

/// What is left to a connection of its environment, in all its shells together.
/// Only requests made before the respective shell starts count.
#[derive(Default)]
struct Allowance {
    variables: usize,
    bytes: usize,
}

impl Allowance {
    /// Whether one more variable is taken; also one that was sent before counts.
    fn take(&mut self, name: &str, value: &str) -> bool {
        self.variables = self.variables.saturating_add(1);
        self.bytes = self.bytes.saturating_add(name.len() + value.len());
        self.variables <= MAX_ENVIRONMENT_VARIABLES && self.bytes <= MAX_ENVIRONMENT_BYTES
    }
}

struct ChannelReader {
    reader: ChannelReadHalf,
    rows: Arc<AtomicU32>,
}

impl ClientReader for ChannelReader {
    async fn read(&mut self) -> Option<Vec<u8>> {
        loop {
            match self.reader.wait().await? {
                ChannelMsg::Data { data } if !data.is_empty() => return Some(data.to_vec()),
                ChannelMsg::WindowChange { row_height, .. } => {
                    self.rows.store(row_height, Ordering::Relaxed);
                }
                ChannelMsg::Eof | ChannelMsg::Close => return None,
                _ => {}
            }
        }
    }
}

struct ChannelWriter(ChannelWriteHalf<Msg>);

impl ClientWriter for ChannelWriter {
    async fn write(&mut self, data: Vec<u8>) -> io::Result<()> {
        self.0.data_bytes(data).await.map_err(io::Error::other)
    }
}

/// One connection's side of the SSH protocol.
struct Handler {
    shared: Arc<Shared>,
    news: mpsc::Sender<News>,
    address: String,
    /// The keys that were tried, and whether each may log in.
    known: HashMap<String, bool>,
    /// Whose signature was good. A key that is only offered says nothing about
    /// who is there: anybody can offer any public key.
    guest: Option<Guest>,
    /// Channels that have their shell.
    started: HashSet<ChannelId>,
    environment: Allowance,
}

impl Handler {
    fn visitor(&self, fingerprint: String) -> Visitor {
        Visitor {
            fingerprint,
            address: self.address.clone(),
        }
    }

    /// Whom `key` lets in, asked when it is offered and when it has signed.
    async fn check(&mut self, key: &PublicKey, algorithm: &Algorithm) -> Option<Visitor> {
        if is_sha1(algorithm) {
            return None;
        }
        let visitor = self.visitor(fingerprint(&key.to_bytes().ok()?));
        let known = match self.known.get(&visitor.fingerprint) {
            Some(known) => *known,
            None if self.known.len() >= MAX_KEYS_TRIED => {
                self.farewell(TOO_MANY_KEYS).await;
                false
            }
            None => {
                let known = self.ask(key, &visitor).await;
                self.known.insert(visitor.fingerprint.clone(), known);
                known
            }
        };
        known.then_some(visitor)
    }

    async fn ask(&mut self, key: &PublicKey, visitor: &Visitor) -> bool {
        let log = get_logger(Some(LOGGER));
        let line = key.to_openssh().unwrap_or_default();
        if parse_public_key(line.trim_end()).is_err() {
            log.info("gateway_key_not_taken");
            return false;
        }
        let known = match self.shared.server.is_known(visitor).await {
            Ok(known) => known,
            Err(refusal) => {
                // No other key would be answered either.
                self.farewell(refusal.text()).await;
                return false;
            }
        };
        if !known {
            log.info("gateway_key_not_known");
        }
        known
    }

    /// Sends the client away, and tells it why. Returns once that is on its way,
    /// so that it is read before anything that this answers.
    async fn farewell(&self, text: &'static str) {
        let (sent, on_its_way) = oneshot::channel();
        if self.news.send(News::Farewell(text, sent)).await.is_ok() {
            let _ = on_its_way.await;
        }
    }

    /// Answers a request that a channel makes of the terminal it is.
    fn answer(
        channel: ChannelId,
        granted: bool,
        session: &mut server::Session,
    ) -> Result<(), russh::Error> {
        if granted {
            session.channel_success(channel)
        } else {
            session.channel_failure(channel)
        }
    }
}

impl server::Handler for Handler {
    type Error = russh::Error;

    /// The library sends one before any key is looked at, so it cannot say which
    /// key is not known.
    fn authentication_banner(
        &mut self,
    ) -> impl std::future::Future<Output = Result<Option<String>, Self::Error>> {
        let page = self.shared.server.keys_page();
        std::future::ready(Ok(Some(format!(
            "A key that is not let in is not known here, or its holder has not signed in for a while.\r\n\
             Sign in and look at {page}\r\n"
        ))))
    }

    async fn auth_publickey_offered(
        &mut self,
        _: &str,
        offer: PublicKeyOffer<'_>,
    ) -> Result<Auth, Self::Error> {
        // The client has proved nothing yet, so nothing is remembered of it.
        let known = self.check(offer.public_key, offer.algorithm).await;
        Ok(known.map_or_else(Auth::reject, |_| Auth::Accept))
    }

    async fn auth_publickey(
        &mut self,
        user: &str,
        key: VerifiedPublicKey<'_>,
    ) -> Result<Auth, Self::Error> {
        let Some(visitor) = self.check(key.public_key, key.algorithm).await else {
            return Ok(Auth::reject());
        };
        get_logger(Some(LOGGER)).info("gateway_logged_in");
        self.guest = Some(Guest {
            visitor,
            wanted: user.to_owned(),
        });
        let _ = self.news.send(News::LoggedIn).await;
        Ok(Auth::Accept)
    }

    async fn channel_open_session(
        &mut self,
        channel: Channel<Msg>,
        reply: ChannelOpenHandle,
        _: &mut server::Session,
    ) -> Result<(), Self::Error> {
        // Unanswered, the reply refuses the channel.
        if let Some(guest) = self.guest.clone() {
            let opened = News::Opened(channel, guest);
            if self.news.send(opened).await.is_ok() {
                reply.accept().await;
            }
        }
        Ok(())
    }

    fn channel_close(
        &mut self,
        channel: ChannelId,
        _: &mut server::Session,
    ) -> impl std::future::Future<Output = Result<(), Self::Error>> {
        self.started.remove(&channel);
        std::future::ready(Ok(()))
    }

    fn pty_request(
        &mut self,
        channel: ChannelId,
        _: &str,
        _: u32,
        _: u32,
        _: u32,
        _: u32,
        _: &[(Pty, u32)],
        session: &mut server::Session,
    ) -> impl std::future::Future<Output = Result<(), Self::Error>> {
        std::future::ready(Self::answer(channel, true, session))
    }

    fn env_request(
        &mut self,
        channel: ChannelId,
        name: &str,
        value: &str,
        session: &mut server::Session,
    ) -> impl std::future::Future<Output = Result<(), Self::Error>> {
        if self.started.contains(&channel) {
            return std::future::ready(Self::answer(channel, false, session));
        }
        if !self.environment.take(name, value) {
            get_logger(Some(LOGGER)).warn("gateway_too_much_environment");
            // Ends the connection.
            return std::future::ready(Err(russh::Error::RequestDenied));
        }
        std::future::ready(Self::answer(channel, is_wanted(name), session))
    }

    fn window_change_request(
        &mut self,
        channel: ChannelId,
        _: u32,
        _: u32,
        _: u32,
        _: u32,
        session: &mut server::Session,
    ) -> impl std::future::Future<Output = Result<(), Self::Error>> {
        std::future::ready(Self::answer(channel, true, session))
    }

    fn shell_request(
        &mut self,
        channel: ChannelId,
        session: &mut server::Session,
    ) -> impl std::future::Future<Output = Result<(), Self::Error>> {
        // Of which a channel has one.
        std::future::ready(Self::answer(channel, self.started.insert(channel), session))
    }

    fn exec_request(
        &mut self,
        channel: ChannelId,
        _: &[u8],
        session: &mut server::Session,
    ) -> impl std::future::Future<Output = Result<(), Self::Error>> {
        std::future::ready(Self::answer(channel, false, session))
    }

    fn subsystem_request(
        &mut self,
        channel: ChannelId,
        _: &str,
        session: &mut server::Session,
    ) -> impl std::future::Future<Output = Result<(), Self::Error>> {
        std::future::ready(Self::answer(channel, false, session))
    }

    fn x11_request(
        &mut self,
        channel: ChannelId,
        _: bool,
        _: &str,
        _: &str,
        _: u32,
        session: &mut server::Session,
    ) -> impl std::future::Future<Output = Result<(), Self::Error>> {
        std::future::ready(Self::answer(channel, false, session))
    }
}

#[cfg(test)]
#[path = "login_tests.rs"]
mod tests;
