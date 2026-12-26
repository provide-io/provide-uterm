// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! `uterm proxy`: a WebSocket server whose every client gets its own telnet
//! connection to one remote host, and the page that opens one.

use std::convert::Infallible;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use axum::body::Body;
use axum::Router;
use bytes::Bytes;
use clap::{Args, ValueEnum};
use futures_util::future::{ready, Either};
use futures_util::{SinkExt as _, StreamExt as _};
use hyper::body::Incoming;
use hyper::header::{
    HeaderValue, CONNECTION, SEC_WEBSOCKET_ACCEPT, SEC_WEBSOCKET_KEY, SEC_WEBSOCKET_VERSION,
    UPGRADE,
};
use hyper::server::conn::http1;
use hyper::service::{service_fn, Service as _};
use hyper::upgrade::Upgraded;
use hyper::{Method, Request, Response, StatusCode};
use hyper_util::rt::{TokioIo, TokioTimer};
use hyper_util::service::TowerToHyperService;
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::Semaphore;
use tokio::task::JoinSet;
use tokio::time::{interval_at, timeout, Instant};
use tokio_tungstenite::tungstenite::handshake::derive_accept_key;
use tokio_tungstenite::tungstenite::protocol::frame::coding::CloseCode;
use tokio_tungstenite::tungstenite::protocol::{CloseFrame, Role, WebSocketConfig};
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::WebSocketStream;
use tokio_util::sync::CancellationToken;

use super::console::printable;
use super::{CliError, Console};
use crate::defaults::{
    BIND_ALL, PROXY_POLL_MS, PROXY_PORT, PROXY_WS_PATH, WS_PING_INTERVAL, WS_PING_TIMEOUT,
};
use crate::server::terminal_page;
use crate::transports::{ConnectOptions, ConnectionTransport, TelnetTransport, Utf8Decoder};

/// Most browsers served at once.
const MAX_CONNECTIONS: usize = 1024;
/// Largest message a browser may send: a large paste.
const MAX_MESSAGE_BYTES: usize = 1024 * 1024;
/// Read from the remote at once.
const READ_BYTES: usize = 4096;
/// How long a client may take to ask for something.
const HEADER_TIMEOUT: Duration = Duration::from_secs(30);
/// How long a browser that takes nothing is kept.
const WRITE_TIMEOUT: Duration = Duration::from_secs(20);
/// How long connections get to end when the command stops.
const SHUTDOWN_GRACE: Duration = Duration::from_secs(2);
/// Accept failures in a row before the listener is given up.
const MAX_ACCEPT_ERRORS: u32 = 100;
const ACCEPT_RETRY: Duration = Duration::from_millis(50);

/// The protocol spoken to the remote host.
#[derive(Clone, Copy, PartialEq, Eq, ValueEnum)]
enum Transport {
    Telnet,
    Ssh,
}

/// Arguments of `uterm proxy`.
#[derive(Args)]
pub(super) struct ProxyArgs {
    /// remote BBS hostname or IP
    #[arg(value_name = "HOST")]
    host: String,
    /// remote BBS port
    #[arg(value_name = "PORT", value_parser = clap::value_parser!(u16).range(1..))]
    bbs_port: u16,
    /// local HTTP listen port
    #[arg(long, short, value_name = "PORT", default_value_t = PROXY_PORT)]
    port: u16,
    /// bind address
    #[arg(long, value_name = "ADDR", default_value = BIND_ALL)]
    bind: String,
    /// WebSocket endpoint path
    #[arg(long, value_name = "PATH", default_value = PROXY_WS_PATH, value_parser = ws_path)]
    path: String,
    /// serve a page with a terminal from this frontend directory
    #[arg(long, value_name = "DIR")]
    frontend_dir: Option<PathBuf>,
    /// outbound transport protocol
    #[arg(long, value_enum, default_value = "telnet")]
    transport: Transport,
}

/// A path a request can have: absolute, printable ASCII, no query.
fn ws_path(text: &str) -> Result<String, String> {
    let usable = |b: u8| b.is_ascii_graphic() && !matches!(b, b'?' | b'#');
    if text.starts_with('/') && text.bytes().all(usable) {
        Ok(text.to_owned())
    } else {
        Err("must start with / and have no query, fragment or space".to_owned())
    }
}

/// Where a browser's connection goes.
struct Target {
    host: String,
    port: u16,
    path: String,
    /// What is served beside the socket.
    page: Option<Router>,
}

type Reply = Response<Body>;

fn status(code: StatusCode) -> Reply {
    let mut reply = Response::new(Body::empty());
    *reply.status_mut() = code;
    reply
}

fn has_token(request: &Request<Incoming>, name: &hyper::header::HeaderName, token: &str) -> bool {
    request
        .headers()
        .get_all(name)
        .iter()
        .filter_map(|value| value.to_str().ok())
        .flat_map(|value| value.split(','))
        .any(|value| value.trim().eq_ignore_ascii_case(token))
}

/// The answer to a WebSocket handshake, or what is wrong with it.
fn accept(request: &Request<Incoming>, path: &str) -> Result<Reply, Reply> {
    if request.uri().path() != path {
        return Err(status(StatusCode::NOT_FOUND));
    }
    let asks = request.method() == Method::GET
        && has_token(request, &CONNECTION, "upgrade")
        && has_token(request, &UPGRADE, "websocket")
        && has_token(request, &SEC_WEBSOCKET_VERSION, "13");
    let key = request.headers().get(SEC_WEBSOCKET_KEY).filter(|_| asks);
    let accepted = key
        .map(|key| derive_accept_key(key.as_bytes()))
        .and_then(|key| HeaderValue::from_str(&key).ok());
    let Some(accepted) = accepted else {
        let mut reply = status(StatusCode::UPGRADE_REQUIRED);
        let headers = reply.headers_mut();
        headers.insert(UPGRADE, HeaderValue::from_static("websocket"));
        headers.insert(SEC_WEBSOCKET_VERSION, HeaderValue::from_static("13"));
        return Err(reply);
    };
    let mut reply = status(StatusCode::SWITCHING_PROTOCOLS);
    let headers = reply.headers_mut();
    headers.insert(CONNECTION, HeaderValue::from_static("Upgrade"));
    headers.insert(UPGRADE, HeaderValue::from_static("websocket"));
    headers.insert(SEC_WEBSOCKET_ACCEPT, accepted);
    Ok(reply)
}

type Socket = WebSocketStream<TokioIo<Upgraded>>;

/// Ends the socket with `code`, waiting a little for the browser.
async fn close(mut socket: Socket, code: CloseCode, reason: &'static str) {
    let frame = CloseFrame {
        code,
        reason: reason.into(),
    };
    // It may be gone already, which is as well.
    let _ = timeout(SHUTDOWN_GRACE, socket.close(Some(frame))).await;
}

/// Copies both ways until either side ends or `stop`.
async fn pump(socket: &mut Socket, remote: &dyn ConnectionTransport, stop: &CancellationToken) {
    let (mut to_browser, mut from_browser) = socket.split();
    let (pings, mut pinged) = tokio::sync::mpsc::channel::<()>(1);
    let to_remote = async {
        let quiet = Duration::from_secs(WS_PING_INTERVAL + WS_PING_TIMEOUT);
        // Pongs are messages too: a browser that is there is never quiet.
        while let Ok(Some(Ok(message))) = timeout(quiet, from_browser.next()).await {
            let data = match &message {
                Message::Text(text) => text.as_bytes(),
                Message::Binary(data) => data.as_ref(),
                Message::Close(_) => return,
                _ => continue,
            };
            if !data.is_empty() && remote.send(data).await.is_err() {
                return;
            }
        }
    };
    let to_socket = async {
        let mut decoder = Utf8Decoder::default();
        let poll = Duration::from_millis(PROXY_POLL_MS);
        loop {
            let received = tokio::select! {
                Some(()) = pinged.recv() => Ok(None),
                received = remote.receive(READ_BYTES, poll) => received.map(Some),
            };
            let (message, last) = match received {
                Ok(None) => (Message::Ping(Bytes::new()), false),
                // The page renders text only, as the reference sends.
                Ok(Some(data)) => (Message::text(decoder.decode(&data)), false),
                Err(_) => (Message::text(decoder.finish()), true),
            };
            let nothing = matches!(&message, Message::Text(text) if text.is_empty());
            if !nothing {
                let sent = timeout(WRITE_TIMEOUT, to_browser.send(message)).await;
                if !matches!(sent, Ok(Ok(()))) {
                    return;
                }
            }
            if last {
                return;
            }
        }
    };
    let keep_alive = async {
        let every = Duration::from_secs(WS_PING_INTERVAL);
        let mut ticks = interval_at(Instant::now() + every, every);
        loop {
            ticks.tick().await;
            // One still queued is as good.
            let _ = pings.try_send(());
        }
    };
    tokio::select! {
        () = to_remote => {}
        () = to_socket => {}
        () = keep_alive => {}
        () = stop.cancelled() => {}
    }
}

async fn session(
    socket: TokioIo<Upgraded>,
    target: &Target,
    remote: &dyn ConnectionTransport,
    stop: &CancellationToken,
) {
    let config = WebSocketConfig::default()
        .max_message_size(Some(MAX_MESSAGE_BYTES))
        .max_frame_size(Some(MAX_MESSAGE_BYTES));
    let mut socket = WebSocketStream::from_raw_socket(socket, Role::Server, Some(config)).await;
    let options = ConnectOptions::default();
    let connected = tokio::select! {
        connected = remote.connect(&target.host, target.port, &options) => connected,
        () = stop.cancelled() => return close(socket, CloseCode::Away, "").await,
    };
    if connected.is_err() {
        return close(socket, CloseCode::Error, "upstream connect failed").await;
    }
    pump(&mut socket, remote, stop).await;
    // It never fails: the remote is gone either way.
    let _ = remote.disconnect().await;
    let code = if stop.is_cancelled() {
        CloseCode::Away
    } else {
        CloseCode::Normal
    };
    close(socket, code, "").await;
}

/// Serves one client: any number of requests, the last of which may become a
/// WebSocket.
async fn connection(stream: TcpStream, target: Arc<Target>, stop: CancellationToken) {
    // Keystrokes must not wait for more. Fails on a dead socket only.
    let _ = stream.set_nodelay(true);
    let (upgrades, mut upgraded) = tokio::sync::mpsc::channel(1);
    let served = Arc::clone(&target);
    let service = service_fn(move |mut request: Request<Incoming>| {
        // The socket goes first, as in the reference.
        let page = served.page.clone();
        let page = page.filter(|_| request.uri().path() != served.path);
        if let Some(page) = page {
            return Either::Left(TowerToHyperService::new(page).call(request));
        }
        let reply = match accept(&request, &served.path) {
            Ok(reply) => {
                // The one connection upgrades once.
                let _ = upgrades.try_send(hyper::upgrade::on(&mut request));
                reply
            }
            Err(reply) => reply,
        };
        Either::Right(ready(Ok::<_, Infallible>(reply)))
    });
    let http = http1::Builder::new()
        .timer(TokioTimer::new())
        .header_read_timeout(HEADER_TIMEOUT)
        .serve_connection(TokioIo::new(stream), service)
        .with_upgrades();
    tokio::select! {
        // A connection that breaks is the client's affair.
        _ = http => {}
        () = stop.cancelled() => return,
    }
    if let Some(upgrade) = upgraded.recv().await {
        if let Ok(socket) = upgrade.await {
            let remote = TelnetTransport::new();
            session(TokioIo::new(socket), &target, &remote, &stop).await;
        }
    }
}

/// Serves until `shutdown`, then gives the connections a moment to end.
async fn serve(
    listener: TcpListener,
    target: Target,
    shutdown: &CancellationToken,
) -> std::io::Result<()> {
    let target = Arc::new(target);
    let permits = Arc::new(Semaphore::new(MAX_CONNECTIONS));
    let stop = shutdown.child_token();
    let mut connections = JoinSet::new();
    let mut failures = 0;
    let result = loop {
        while connections.try_join_next().is_some() {}
        let accepted = async {
            let permit = Arc::clone(&permits).acquire_owned().await;
            (permit, listener.accept().await)
        };
        let (permit, accepted) = tokio::select! {
            accepted = accepted => accepted,
            () = shutdown.cancelled() => break Ok(()),
        };
        match accepted {
            Ok((stream, _)) => {
                failures = 0;
                let connection = connection(stream, Arc::clone(&target), stop.clone());
                connections.spawn(async move {
                    connection.await;
                    drop(permit);
                });
            }
            Err(error) => {
                failures += 1;
                if failures >= MAX_ACCEPT_ERRORS {
                    break Err(error);
                }
                tokio::time::sleep(ACCEPT_RETRY).await;
            }
        }
    };
    stop.cancel();
    let drain = async { while connections.join_next().await.is_some() {} };
    // What outlasts the grace period is aborted when the set drops.
    let _ = timeout(SHUTDOWN_GRACE, drain).await;
    result
}

/// Runs `uterm proxy`.
pub(super) async fn run_proxy(
    args: ProxyArgs,
    console: &Console,
    shutdown: &CancellationToken,
) -> Result<(), CliError> {
    if args.transport == Transport::Ssh {
        // The reference has no such transport and the Go port dials without a
        // credential, so neither ever logs in. Refused before a browser waits.
        return Err(CliError::Failed(
            "--transport ssh cannot log in: this command takes no SSH credentials".to_owned(),
        ));
    }
    let title = format!("uterm \u{2014} {}:{}", args.host, args.bbs_port);
    let page = args.frontend_dir.map(|directory| {
        let shown = printable(&directory.display().to_string());
        terminal_page(directory, &title, &args.path)
            .ok_or_else(|| CliError::Failed(format!("no terminal page in {shown}")))
    });
    let page = page.transpose()?;
    let address = format!("{}:{}", args.bind, args.port);
    let failed = |source| CliError::Listen {
        address: address.clone(),
        source,
    };
    let bind = args.bind.trim_matches(['[', ']']);
    let listener = TcpListener::bind((bind, args.port)).await.map_err(failed)?;
    let port = listener.local_addr().map_err(failed)?.port();
    console.line(&format!(
        "uterm proxy  telnet://{}:{}  ->  ws://{}:{port}{}",
        args.host, args.bbs_port, args.bind, args.path
    ))?;
    if page.is_some() {
        console.line(&format!("  terminal   http://{}:{port}/", args.bind))?;
    }
    let target = Target {
        host: args.host,
        port: args.bbs_port,
        path: args.path,
        page,
    };
    serve(listener, target, shutdown).await.map_err(failed)
}

#[cfg(test)]
mod tests {
    use super::ws_path;

    #[test]
    fn a_path_is_one_a_request_can_have() {
        assert_eq!(ws_path("/ws/terminal").as_deref(), Ok("/ws/terminal"));
        for text in ["", "ws", "/a b", "/a?b", "/a#b", "/\u{7}", "/é"] {
            assert!(ws_path(text).is_err(), "{text:?}");
        }
    }
}
