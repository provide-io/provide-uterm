// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! The SSH gateway.

use std::borrow::Cow;
use std::collections::{BTreeMap, HashSet};
use std::fmt;
use std::future::Future;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use provide_telemetry::get_logger;
use russh::keys::{Algorithm, HashAlg, PublicKey};
use russh::server::{
    self, Auth, ChannelOpenHandle, Msg, PublicKeyOffer, Response, VerifiedPublicKey,
};
use russh::{
    Channel, ChannelId, ChannelMsg, ChannelReadHalf, ChannelWriteHalf, MethodKind, MethodSet,
    Preferred, Pty, SshId,
};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::mpsc;
use tokio::task::JoinSet;
use tokio::time::Instant;

use super::control::append_colormode;
use super::iac::derive_colormode;
use super::pump::{ClientReader, ClientWriter, Protocol, Session};
use super::token_file::TokenFile;
use super::{
    bind, serve, ConnectionLimiter, GatewayError, GatewayLimits, HostKey, UpstreamOptions, LOGGER,
};
use crate::auth::{ResolvedIdentity, SshKeyResolver};
use crate::controlchannel::encode_control_frame;
use crate::ctrlmsg::{make_identity, CtrlMsgError, IdentityOptions};

const SERVER_ID: &str = "SSH-2.0-provide-uterm";
/// Input buffered per session before the client has to wait.
const WINDOW_BYTES: u32 = 256 * 1024;
const MAX_PACKET_BYTES: u32 = 32 * 1024;
/// Finds clients that vanished without a word.
const KEEPALIVE_INTERVAL: Duration = Duration::from_secs(60);
/// How long sessions may take to end once their client is gone.
const FAREWELL_TIMEOUT: Duration = Duration::from_secs(5);
/// Longest user name or terminal description looked at.
const MAX_NAME_BYTES: usize = 256;

/// How an [`SshWsGateway`] behaves.
#[derive(Clone, Default)]
pub struct SshGatewayOptions {
    /// How the upstream is treated.
    pub upstream: UpstreamOptions,
    /// What clients may use.
    pub limits: GatewayLimits,
    /// The host key file, mode 0600. Without one every run has a new key.
    pub server_key: Option<PathBuf>,
    /// Knows whom a public key belongs to. The upstream is told on every
    /// WebSocket, in an `identity` frame.
    pub key_resolver: Option<Arc<dyn SshKeyResolver>>,
    /// Only lets in keys the resolver knows. Otherwise any key, any password
    /// and keyboard-interactive are accepted, without an identity.
    pub require_resolver: bool,
    /// Permits an address other than loopback without
    /// [`require_resolver`](Self::require_resolver).
    pub allow_unauthenticated: bool,
    /// Signs the `identity` frames; unsigned when empty.
    pub upstream_proxy_secret: Vec<u8>,
    /// Keeps resume tokens across restarts. A directory holds one per key.
    pub token_file: Option<PathBuf>,
}

impl fmt::Debug for SshGatewayOptions {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SshGatewayOptions")
            .field("upstream", &self.upstream)
            .field("limits", &self.limits)
            .field("server_key", &self.server_key)
            .field("key_resolver", &self.key_resolver.is_some())
            .field("require_resolver", &self.require_resolver)
            .field("allow_unauthenticated", &self.allow_unauthenticated)
            .field("signs_identity", &!self.upstream_proxy_secret.is_empty())
            .field("token_file", &self.token_file)
            .finish()
    }
}

/// An SSH server whose every shell is a session on a terminal server.
#[derive(Debug, Clone)]
pub struct SshWsGateway {
    shared: Arc<Shared>,
    host_key: PublicKey,
}

struct Shared {
    url: String,
    options: SshGatewayOptions,
    config: Arc<server::Config>,
}

impl fmt::Debug for Shared {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Shared")
            .field("url", &self.url)
            .field("options", &self.options)
            .finish_non_exhaustive()
    }
}

impl SshWsGateway {
    /// A gateway to the `ws://` or `wss://` URL of a terminal. Loads the host
    /// key, or generates one.
    ///
    /// # Errors
    ///
    /// When the URL, an option or the host key is invalid.
    pub fn new(url: &str, options: SshGatewayOptions) -> Result<Self, GatewayError> {
        options.upstream.validate(url)?;
        options.limits.validate()?;
        if options.require_resolver && options.key_resolver.is_none() {
            return Err(GatewayError::invalid(
                "require_resolver",
                "needs a key_resolver",
            ));
        }
        let host_key = match &options.server_key {
            Some(path) => HostKey::load(path)?,
            None => HostKey::generate()?,
        }
        .into_inner();
        let public_key = host_key.public_key().clone();
        let config = server_config(&options, host_key);
        Ok(Self {
            shared: Arc::new(Shared {
                url: url.to_owned(),
                options,
                config: Arc::new(config),
            }),
            host_key: public_key,
        })
    }

    /// The `SHA256:` fingerprint clients are shown.
    #[must_use]
    pub fn host_key_fingerprint(&self) -> String {
        fingerprint(&self.host_key)
    }

    /// Listens on `host` and `port`; port 0 picks a free one.
    ///
    /// # Errors
    ///
    /// When `host` is not loopback and clients need no known key, unless
    /// [`allow_unauthenticated`](SshGatewayOptions::allow_unauthenticated) is
    /// set; or when the address cannot be listened on.
    pub async fn start(&self, host: &str, port: u16) -> Result<TcpListener, GatewayError> {
        let options = &self.shared.options;
        let open = options.require_resolver || options.allow_unauthenticated;
        bind("SSH", host, port, open).await
    }

    /// Serves connections until `shutdown` completes, which ends them all.
    ///
    /// # Errors
    ///
    /// When the listener keeps failing.
    pub async fn serve(
        &self,
        listener: TcpListener,
        shutdown: impl Future<Output = ()>,
    ) -> Result<(), GatewayError> {
        let limiter = ConnectionLimiter::of(&self.shared.options.limits);
        serve(
            listener,
            |ip| limiter.admit(ip),
            shutdown,
            |stream, slot| {
                let shared = Arc::clone(&self.shared);
                async move {
                    let _slot = slot;
                    shared.handle(stream).await;
                }
            },
        )
        .await
    }
}

fn fingerprint(key: &PublicKey) -> String {
    key.fingerprint(HashAlg::Sha256).to_string()
}

fn server_config(options: &SshGatewayOptions, host_key: russh::keys::PrivateKey) -> server::Config {
    let mut methods = MethodSet::empty();
    methods.push(MethodKind::PublicKey);
    if !options.require_resolver {
        methods.push(MethodKind::Password);
        methods.push(MethodKind::KeyboardInteractive);
    }
    let mut preferred = Preferred::DEFAULT;
    // No SHA-1 signatures, by the host or by clients.
    preferred.key.to_mut().retain(|a| !is_sha1(a));

    let mut config = server::Config::default();
    config.server_id = SshId::Standard(Cow::Borrowed(SERVER_ID));
    config.methods = methods;
    config.auth_rejection_time_initial = Some(Duration::ZERO);
    config.keys = vec![host_key];
    config.window_size = WINDOW_BYTES;
    config.maximum_packet_size = MAX_PACKET_BYTES;
    config.max_channels = options.limits.max_channels_per_connection;
    config.preferred = preferred;
    config.max_auth_attempts = options.limits.max_auth_attempts;
    // Sessions have their own idle timeout, which counts output too.
    config.inactivity_timeout = None;
    config.keepalive_interval = Some(KEEPALIVE_INTERVAL);
    config
}

fn is_sha1(algorithm: &Algorithm) -> bool {
    matches!(algorithm, Algorithm::Rsa { hash: None })
}

impl Shared {
    async fn handle(self: Arc<Self>, stream: TcpStream) {
        let log = |message: String| get_logger(Some(LOGGER)).debug(&message);
        let limits = &self.options.limits;
        let (opened_tx, mut opened) = mpsc::channel(limits.max_channels_per_connection);
        let handler = Handler {
            shared: Arc::clone(&self),
            opened: opened_tx,
            client: ClientKey::default(),
            offers: 0,
            started: HashSet::new(),
        };
        let mut deadline = Instant::now() + limits.handshake_timeout;
        let start = server::start_stream(Arc::clone(&self.config), stream, handler);
        let (handle, connection) = match tokio::time::timeout_at(deadline, start).await {
            Ok(Ok(started)) => started,
            Ok(Err(error)) => return log(format!("ssh_connection failed: {error}")),
            Err(_) => return log("ssh_connection timed out".to_owned()),
        };
        tokio::pin!(connection);
        let mut channels = JoinSet::new();
        loop {
            tokio::select! {
                ended = &mut connection => {
                    if let Err(error) = ended {
                        log(format!("ssh_connection failed: {error}"));
                    }
                    break;
                }
                Some((channel, client)) = opened.recv() => {
                    channels.spawn(Arc::clone(&self).serve_channel(handle.clone(), channel, client));
                }
                Some(_) = channels.join_next() => {
                    deadline = Instant::now() + limits.handshake_timeout;
                }
                () = tokio::time::sleep_until(deadline), if channels.is_empty() => {
                    return log("ssh_connection without a session".to_owned());
                }
            }
        }
        // The channels saw the connection end; let them tell the upstream.
        let ended = async { while channels.join_next().await.is_some() {} };
        let _ = tokio::time::timeout(FAREWELL_TIMEOUT, ended).await;
    }

    async fn serve_channel(
        self: Arc<Self>,
        handle: server::Handle,
        channel: Channel<Msg>,
        client: ClientKey,
    ) {
        let id = channel.id();
        let (mut reader, writer) = channel.split();
        let limits = &self.options.limits;
        let environment = wait_for_shell(&mut reader);
        let shell = tokio::time::timeout(limits.handshake_timeout, environment).await;
        if let Ok(Some((term, env))) = shell {
            let mode = derive_colormode(&term, &env);
            let token_file = self.options.token_file.as_deref().and_then(|base: &Path| {
                TokenFile::for_fingerprint(base, client.fingerprint.as_deref())
            });
            Session::new(
                ChannelReader(reader),
                ChannelWriter(writer),
                Protocol::Raw,
                &self.options.upstream,
                limits,
            )
            .with_identity(client.identity)
            .run(&append_colormode(&self.url, mode), token_file)
            .await;
        }
        let farewell = async {
            // Each fails only once the connection is gone.
            let _ = handle.exit_status_request(id, 0).await;
            let _ = handle.eof(id).await;
            let _ = handle.close(id).await;
        };
        let _ = tokio::time::timeout(FAREWELL_TIMEOUT, farewell).await;
    }
}

/// Collects what the client says about its terminal until it asks for a shell.
/// `None` when it leaves instead.
async fn wait_for_shell(
    reader: &mut ChannelReadHalf,
) -> Option<(String, BTreeMap<String, String>)> {
    let mut term_type = String::new();
    let mut env = BTreeMap::new();
    loop {
        match reader.wait().await? {
            ChannelMsg::RequestPty { term, .. } if term.len() <= MAX_NAME_BYTES => {
                term_type = term;
            }
            // Only what the palette depends on is kept.
            ChannelMsg::SetEnv {
                variable_name,
                variable_value,
                ..
            } if matches!(variable_name.as_str(), "TERM" | "COLORTERM")
                && variable_value.len() <= MAX_NAME_BYTES =>
            {
                env.insert(variable_name, variable_value);
            }
            ChannelMsg::RequestShell { .. } | ChannelMsg::Exec { .. } => {
                return Some((term_type, env));
            }
            ChannelMsg::Eof | ChannelMsg::Close => return None,
            _ => {}
        }
    }
}

struct ChannelReader(ChannelReadHalf);

impl ClientReader for ChannelReader {
    async fn read(&mut self) -> Option<Vec<u8>> {
        loop {
            match self.0.wait().await? {
                ChannelMsg::Data { data } if !data.is_empty() => return Some(data.to_vec()),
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

/// The key a client proved to hold, if it logged in with one.
#[derive(Clone, Default)]
struct ClientKey {
    fingerprint: Option<String>,
    /// The `identity` frame, when the resolver knows the key.
    identity: Option<String>,
}

/// One connection's side of the SSH protocol.
struct Handler {
    shared: Arc<Shared>,
    opened: mpsc::Sender<(Channel<Msg>, ClientKey)>,
    client: ClientKey,
    /// Keys offered without proof. The library counts rejections only.
    offers: usize,
    /// Channels that have their shell.
    started: HashSet<ChannelId>,
}

impl Handler {
    /// Whom `key` belongs to, or `None` when it may not log in.
    async fn check_key(
        &self,
        user: &str,
        key: &PublicKey,
        algorithm: &Algorithm,
    ) -> Option<ClientKey> {
        let log = |message: String| get_logger(Some(LOGGER)).info(&message);
        if is_sha1(algorithm) || user.len() > MAX_NAME_BYTES {
            return None;
        }
        let options = &self.shared.options;
        let fingerprint = fingerprint(key);
        let mut client = ClientKey {
            fingerprint: Some(fingerprint.clone()),
            identity: None,
        };
        let Some(resolver) = &options.key_resolver else {
            return Some(client);
        };
        let blob = key.to_bytes().ok()?;
        match resolver.resolve(&fingerprint, &blob, user).await {
            Ok(Some(identity)) => match identity_frame(identity, fingerprint.clone(), options) {
                Ok(frame) => client.identity = Some(frame),
                Err(error) => {
                    log(format!("ssh_key {fingerprint} rejected: {error}"));
                    return None;
                }
            },
            Ok(None) if options.require_resolver => {
                log(format!("ssh_key {fingerprint} rejected: unknown"));
                return None;
            }
            Ok(None) => {}
            Err(error) => {
                log(format!("ssh_key {fingerprint} rejected: {error}"));
                return None;
            }
        }
        Some(client)
    }

    /// Logs in without a key, where that is allowed.
    fn accept_anyone(&mut self) -> Auth {
        // An earlier key, offered or even proven, does not vouch for this login.
        self.client = ClientKey::default();
        if self.shared.options.require_resolver {
            Auth::reject()
        } else {
            Auth::Accept
        }
    }

    /// Answers a shell or exec request, of which a channel has one.
    fn start(
        &mut self,
        channel: ChannelId,
        session: &mut server::Session,
    ) -> Result<(), russh::Error> {
        if self.started.insert(channel) {
            session.channel_success(channel)
        } else {
            session.channel_failure(channel)
        }
    }
}

/// The `identity` frame for a resolved key. The resolver says whose key it is;
/// which key it was is for the gateway to say.
fn identity_frame(
    identity: ResolvedIdentity,
    fingerprint: String,
    options: &SshGatewayOptions,
) -> Result<String, CtrlMsgError> {
    let frame = make_identity(
        &identity.subject,
        IdentityOptions {
            claims: Some(identity.claims),
            fingerprint,
            transport: "ssh".to_owned(),
            secret: options.upstream_proxy_secret.clone(),
        },
    )?;
    Ok(encode_control_frame(&frame))
}

impl server::Handler for Handler {
    type Error = russh::Error;

    async fn auth_password(&mut self, _: &str, _: &str) -> Result<Auth, Self::Error> {
        Ok(self.accept_anyone())
    }

    async fn auth_keyboard_interactive<'a>(
        &'a mut self,
        _: &str,
        _: &str,
        _: Option<Response<'a>>,
    ) -> Result<Auth, Self::Error> {
        Ok(self.accept_anyone())
    }

    async fn auth_publickey_offered(
        &mut self,
        user: &str,
        offer: PublicKeyOffer<'_>,
    ) -> Result<Auth, Self::Error> {
        self.offers += 1;
        if self.offers > self.shared.options.limits.max_auth_attempts {
            return Err(russh::Error::Disconnect);
        }
        let known = self
            .check_key(user, offer.public_key, offer.algorithm)
            .await;
        // The client has proven nothing yet, so nothing is remembered.
        Ok(known.map_or_else(Auth::reject, |_| Auth::Accept))
    }

    async fn auth_publickey(
        &mut self,
        user: &str,
        key: VerifiedPublicKey<'_>,
    ) -> Result<Auth, Self::Error> {
        let client = self.check_key(user, key.public_key, key.algorithm).await;
        Ok(match client {
            Some(client) => {
                self.client = client;
                Auth::Accept
            }
            None => Auth::reject(),
        })
    }

    async fn channel_open_session(
        &mut self,
        channel: Channel<Msg>,
        reply: ChannelOpenHandle,
        _: &mut server::Session,
    ) -> Result<(), Self::Error> {
        // Unanswered, the reply refuses the channel.
        if self
            .opened
            .send((channel, self.client.clone()))
            .await
            .is_ok()
        {
            reply.accept().await;
        }
        Ok(())
    }

    async fn channel_close(
        &mut self,
        channel: ChannelId,
        _: &mut server::Session,
    ) -> Result<(), Self::Error> {
        self.started.remove(&channel);
        Ok(())
    }

    async fn pty_request(
        &mut self,
        channel: ChannelId,
        _: &str,
        _: u32,
        _: u32,
        _: u32,
        _: u32,
        _: &[(Pty, u32)],
        session: &mut server::Session,
    ) -> Result<(), Self::Error> {
        session.channel_success(channel)
    }

    async fn env_request(
        &mut self,
        channel: ChannelId,
        _: &str,
        _: &str,
        session: &mut server::Session,
    ) -> Result<(), Self::Error> {
        session.channel_success(channel)
    }

    async fn shell_request(
        &mut self,
        channel: ChannelId,
        session: &mut server::Session,
    ) -> Result<(), Self::Error> {
        self.start(channel, session)
    }

    async fn exec_request(
        &mut self,
        channel: ChannelId,
        _: &[u8],
        session: &mut server::Session,
    ) -> Result<(), Self::Error> {
        self.start(channel, session)
    }

    async fn subsystem_request(
        &mut self,
        channel: ChannelId,
        _: &str,
        session: &mut server::Session,
    ) -> Result<(), Self::Error> {
        session.channel_failure(channel)
    }

    async fn x11_request(
        &mut self,
        channel: ChannelId,
        _: bool,
        _: &str,
        _: &str,
        _: u32,
        session: &mut server::Session,
    ) -> Result<(), Self::Error> {
        session.channel_failure(channel)
    }

    async fn window_change_request(
        &mut self,
        channel: ChannelId,
        _: u32,
        _: u32,
        _: u32,
        _: u32,
        session: &mut server::Session,
    ) -> Result<(), Self::Error> {
        // Go refuses it too: the protocol to the upstream has no size.
        session.channel_failure(channel)
    }
}
