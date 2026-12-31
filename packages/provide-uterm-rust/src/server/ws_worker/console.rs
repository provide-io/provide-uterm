// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Opening the console a graphical target describes.

use std::net::IpAddr;
use std::sync::Arc;
use std::time::Duration;

use axum::http::StatusCode;
use serde_json::Value;

use crate::graphical::{parse_litevirt_endpoint, parse_rfb_endpoint, Definition, Protocol};
use crate::gui::{GraphicalSession, MemoryGraphicalSession};
use crate::server::{log_info, ApiError};
use crate::serverauth::{connector_addresses, Resolver};
use crate::vnc::{
    dial_litevirt, dial_rfb, LitevirtAiClient, LitevirtSecurity, RfbClient, RfbOptions, VncError,
    VncPassword,
};

// What a refused or failed attach is told. Fixed texts: the caller named a
// target, so which host and why describe the operator's network. The log has
// them.
const EGRESS_REFUSED: &str = "invalid endpoint: the target's host is not an allowed destination";
const RFB_FAILED: &str = "rfb connect failed: the console did not accept a session";
const LITEVIRT_FAILED: &str = "litevirt connect failed: the console did not accept a session";
const HANDSHAKE_FAILED: &str = "gui handshake failed: the console did not complete the handshake";

/// How long attaching to a console may take from looking up its host until it
/// shows a screen, over all addresses of the host.
const ATTACH_TIMEOUT: Duration = Duration::from_secs(15);

/// Connects to `target`, whose host `resolver` finds.
pub(super) async fn open(
    target: &Definition,
    block_private: bool,
    resolver: &dyn Resolver,
) -> Result<Arc<dyn GraphicalSession>, ApiError> {
    let connecting = connect(target, block_private, resolver);
    let opened = tokio::time::timeout(ATTACH_TIMEOUT, connecting).await;
    opened.unwrap_or_else(|_| {
        log_info("gui_attach_timed_out");
        Err(ApiError::error(StatusCode::BAD_GATEWAY, HANDSHAKE_FAILED))
    })
}

async fn connect(
    target: &Definition,
    block_private: bool,
    resolver: &dyn Resolver,
) -> Result<Arc<dyn GraphicalSession>, ApiError> {
    match Protocol::parse(&target.protocol) {
        Some(Protocol::Memory) => {
            let session = MemoryGraphicalSession::new(target.width.max(1), target.height.max(1));
            Ok(Arc::new(session))
        }
        Some(Protocol::Rfb) => rfb(target, block_private, resolver).await,
        Some(Protocol::Litevirt) => litevirt(target, block_private, resolver).await,
        _ => Err(ApiError::error(
            StatusCode::NOT_IMPLEMENTED,
            format!("graphical protocol not supported: {}", target.protocol),
        )),
    }
}

fn refused() -> ApiError {
    log_info("gui_attach_egress_blocked");
    ApiError::error(StatusCode::FORBIDDEN, EGRESS_REFUSED)
}

/// The addresses of `host`, every one of them allowed. They are what is dialled.
async fn approved(
    host: &str,
    block_private: bool,
    resolver: &dyn Resolver,
) -> Result<Vec<IpAddr>, ApiError> {
    connector_addresses(host, block_private, resolver)
        .await
        .map_err(|_| refused())
}

async fn dial_any(
    addresses: &[IpAddr],
    port: u16,
    options: &RfbOptions,
) -> Result<RfbClient, VncError> {
    let mut last = VncError::Closed;
    for address in addresses {
        match dial_rfb(&address.to_string(), port, options).await {
            Ok(client) => return Ok(client),
            Err(error) => last = error,
        }
    }
    Err(last)
}

/// Where the console of an RFB target is, if it may be reached.
async fn locate_rfb(
    target: &Definition,
    block_private: bool,
    resolver: &dyn Resolver,
) -> Result<(Vec<IpAddr>, u16), ApiError> {
    let endpoint = parse_rfb_endpoint(target.endpoint.as_deref());
    let (host, port) = endpoint.map_err(|_| refused())?;
    let addresses = approved(&host, block_private, resolver).await?;
    Ok((addresses, port))
}

async fn rfb(
    target: &Definition,
    block_private: bool,
    resolver: &dyn Resolver,
) -> Result<Arc<dyn GraphicalSession>, ApiError> {
    let (addresses, port) = locate_rfb(target, block_private, resolver).await?;
    let secret = target.secret.as_deref().filter(|secret| !secret.is_empty());
    let options = RfbOptions {
        password: secret.map(|secret| VncPassword::new(secret.as_bytes())),
        ..RfbOptions::default()
    };
    if let Ok(client) = dial_any(&addresses, port, &options).await {
        Ok(Arc::new(client))
    } else {
        log_info("gui_attach_rfb_failed");
        Err(ApiError::error(StatusCode::BAD_GATEWAY, RFB_FAILED))
    }
}

async fn litevirt(
    target: &Definition,
    block_private: bool,
    resolver: &dyn Resolver,
) -> Result<Arc<dyn GraphicalSession>, ApiError> {
    let endpoint = parse_litevirt_endpoint(target.endpoint.as_deref());
    let (host, port) = endpoint.map_err(|_| refused())?;
    let addresses = approved(&host, block_private, resolver).await?;
    let insecure = target.config.get("insecure_no_tls") == Some(&Value::Bool(true));
    let security = if insecure {
        LitevirtSecurity::InsecureLoopback
    } else {
        LitevirtSecurity::Tls
    };
    let vm_name = target.config.get("vm_name").and_then(Value::as_str);
    let connect = async {
        let channel = dial_litevirt(&host, &addresses, port, &security).await?;
        LitevirtAiClient::connect(channel, vm_name.unwrap_or_default()).await
    };
    let failed = |status, public: &'static str| {
        log_info("gui_attach_litevirt_failed");
        ApiError::error(status, public)
    };
    let client = connect
        .await
        .map_err(|_| failed(StatusCode::INTERNAL_SERVER_ERROR, LITEVIRT_FAILED))?;
    let client = Arc::new(client);
    let mut unready = Unready(Some(Arc::clone(&client)));
    let running = Arc::clone(&client);
    // Ends when the console does or the session is closed.
    tokio::spawn(async move {
        let _error = running.run_handshake_and_loop().await;
        log_info("gui_litevirt_ended");
    });
    if client.wait_ready(ATTACH_TIMEOUT).await.is_err() {
        return Err(failed(StatusCode::BAD_GATEWAY, HANDSHAKE_FAILED));
    }
    unready.0 = None;
    Ok(client)
}

/// A console that shows nothing yet. It is closed if nobody waits for it any
/// more, as what drives it runs on its own.
struct Unready(Option<Arc<LitevirtAiClient>>);

impl Drop for Unready {
    fn drop(&mut self) {
        if let Some(client) = &self.0 {
            let _ = client.close();
        }
    }
}

#[cfg(test)]
mod tests {
    use std::io;
    use std::net::SocketAddr;
    use std::sync::Mutex;

    use async_trait::async_trait;
    use axum::response::IntoResponse as _;
    use serde_json::json;
    use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
    use tokio::net::TcpListener;

    use super::*;
    use crate::graphical::{InMemoryRegistry, Registry as _, Scope};

    #[tokio::test(start_paused = true)]
    async fn dropping_an_unready_console_ends_the_pending_handshake() {
        let (_peer, stream) = tokio::io::duplex(64);
        let (reader, writer) = tokio::io::split(stream);
        let client = Arc::new(LitevirtAiClient::from_transport(reader, writer).unwrap());
        let guard = Unready(Some(Arc::clone(&client)));
        let running = client.run_handshake_and_loop();
        tokio::pin!(running);
        assert!(futures_util::poll!(&mut running).is_pending());

        drop(guard);
        let ended = tokio::time::timeout(Duration::from_secs(1), running)
            .await
            .expect("dropping the guard should close the console");
        assert!(matches!(*ended, VncError::Closed));
    }

    /// The addresses of the hosts it lists, and which were asked for.
    struct Recorded(Value, Mutex<Vec<String>>);

    #[async_trait]
    impl Resolver for Recorded {
        async fn resolve(&self, host: &str) -> io::Result<Vec<IpAddr>> {
            self.1.lock().unwrap().push(host.to_owned());
            let found = self.0[host].as_array().unwrap().iter();
            Ok(found
                .map(|ip| ip.as_str().unwrap().parse().unwrap())
                .collect())
        }
    }

    fn definition(target: &Value) -> Definition {
        let text = |key: &str| target[key].as_str().unwrap_or_default().to_owned();
        Definition {
            target_id: text("target_id"),
            tenant_id: text("tenant_id"),
            protocol: text("protocol"),
            endpoint: target["endpoint"].as_str().map(str::to_owned),
            ..Definition::default()
        }
    }

    #[tokio::test]
    async fn an_incomplete_console_address_is_refused_before_resolution() {
        let raw = std::fs::read_to_string("../../spec/gui_attach.json").unwrap();
        let corpus: Value = serde_json::from_str(&raw).unwrap();
        let case = &corpus["invalid_endpoint"];
        let resolver = Recorded(json!({}), Mutex::default());
        let expected = ApiError::error(StatusCode::FORBIDDEN, case["error"].as_str().unwrap());
        assert_eq!(case["status"], StatusCode::FORBIDDEN.as_u16());
        let mut checked = 0;
        for protocol in case["protocols"].as_array().unwrap() {
            for endpoint in case["endpoints"].as_array().unwrap() {
                let target = definition(&json!({"protocol": protocol, "endpoint": endpoint}));
                let result = open(&target, false, &resolver).await;
                assert_eq!(
                    result.err().as_ref(),
                    Some(&expected),
                    "{protocol} {endpoint}"
                );
                checked += 1;
            }
        }
        assert_eq!(checked, 4);
        assert_eq!(resolver.1.into_inner().unwrap().len(), 0);
    }

    #[tokio::test]
    async fn a_console_is_dialled_at_the_addresses_that_were_checked() {
        let corpus = include_str!(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../provide-uterm-ts/testdata/security_connectors_golden.json"
        ));
        let corpus: Value = serde_json::from_str(corpus).unwrap();
        // The targets and the names are those of the relay's section.
        let registry = InMemoryRegistry::new();
        for target in corpus["vnc_upstream"]["targets"].as_array().unwrap() {
            registry.add_static(&definition(target)).unwrap();
        }
        let cases = corpus["gui_attach"].as_array().unwrap();
        assert_eq!(cases.len(), 9);
        let acme = Scope::for_tenant("acme").unwrap();
        for case in cases {
            let names = corpus["vnc_upstream"]["resolver"].clone();
            let resolver = Recorded(names, Mutex::default());
            let strict = case["block_private"] == true;
            let id = case["target_id"].as_str().unwrap();
            let mut dialled = Vec::new();
            let status = match registry.get(&acme, id).unwrap() {
                None => 404,
                Some(target) if target.protocol == "memory" => {
                    assert!(open(&target, strict, &resolver).await.is_ok());
                    200
                }
                Some(target) => match locate_rfb(&target, strict, &resolver).await {
                    Err(refused) => {
                        let opened = open(&target, strict, &resolver).await;
                        let refused = refused.into_response().status();
                        assert_eq!(opened.err().unwrap().into_response().status(), refused);
                        refused.as_u16()
                    }
                    // Nothing answered there when the corpus was recorded.
                    Ok((addresses, port)) => {
                        let sockets = addresses.into_iter().map(|ip| SocketAddr::new(ip, port));
                        dialled = sockets.map(|socket| socket.to_string()).collect();
                        assert_eq!(resolver.1.lock().unwrap().len(), 1);
                        502
                    }
                },
            };
            assert_eq!(case["dialled"], json!(dialled), "{case}");
            assert_eq!(case["status"], status, "{case}");
        }
    }

    /// Nothing listens on the first address, and what listens on the second is
    /// no console.
    #[tokio::test]
    async fn every_checked_address_is_tried_and_the_name_is_looked_up_once() {
        let listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let names = json!({"console.invalid": ["::1", "127.0.0.1"]});
        let resolver = Recorded(names, Mutex::default());
        let target = definition(&json!({
            "protocol": "rfb", "endpoint": format!("console.invalid:{port}"),
        }));
        let hangs_up = async { drop(listener.accept().await.unwrap()) };
        let (opened, ()) = tokio::join!(open(&target, false, &resolver), hangs_up);
        let status = opened.err().unwrap().into_response().status();
        assert_eq!(status, StatusCode::BAD_GATEWAY);
        assert_eq!(*resolver.1.lock().unwrap(), ["console.invalid"]);
    }

    /// A console that speaks first asks for a password, and the one that is
    /// configured is used.
    #[tokio::test]
    async fn the_configured_password_answers_the_console() {
        let listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let resolver = Recorded(json!({}), Mutex::default());
        let target = Definition {
            protocol: "rfb".to_owned(),
            endpoint: Some(format!("127.0.0.1:{port}")),
            secret: Some("s".to_owned()),
            ..Definition::default()
        };
        let console = async {
            let (mut stream, _) = listener.accept().await.unwrap();
            stream.write_all(b"RFB 003.008\n").await.unwrap();
            stream.read_exact(&mut [0; 12]).await.unwrap();
            // It has the one kind of login, by password, and asks for it.
            stream.write_all(&[1, 2]).await.unwrap();
            assert_eq!(stream.read_u8().await.unwrap(), 2);
            stream.write_all(&[7; 16]).await.unwrap();
            stream.read_exact(&mut [0; 16]).await.unwrap();
        };
        let (opened, ()) = tokio::join!(open(&target, false, &resolver), console);
        assert!(opened.is_err());
    }

    /// Every step has a limit of its own; this one is for all of them.
    #[tokio::test(start_paused = true)]
    async fn attaching_to_a_console_ends_in_time_as_a_whole() {
        let listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let resolver = Recorded(
            json!({"console.invalid": ["127.0.0.1", "127.0.0.1", "127.0.0.1"]}),
            Mutex::default(),
        );
        for protocol in ["rfb", "litevirt"] {
            let config = json!({"vm_name": "vm", "insecure_no_tls": true});
            let target = Definition {
                protocol: protocol.to_owned(),
                endpoint: Some(format!("console.invalid:{port}")),
                config: config.as_object().unwrap().clone(),
                ..Definition::default()
            };
            // It takes everybody in and never says a word.
            let taking = async {
                let mut taken = Vec::new();
                loop {
                    taken.push(listener.accept().await.unwrap());
                }
            };
            let begun = tokio::time::Instant::now();
            let refused: Result<_, ()> = tokio::select! {
                opened = open(&target, false, &resolver) => Ok(opened.err().unwrap()),
                () = taking => Err(()),
            };
            // The clock of the test may be ahead of the connection: then it is
            // the step of connecting that ends.
            let status = refused.unwrap().into_response().status();
            assert!(status.is_server_error(), "{protocol} {status}");
            let took = begun.elapsed();
            let late = ATTACH_TIMEOUT + Duration::from_millis(100);
            assert!(took <= late, "{protocol} {took:?}");
        }
    }

    #[tokio::test]
    async fn a_litevirt_console_is_reached_without_tls_only_if_it_says_so() {
        for (insecure, first) in [(json!(true), b'P'), (json!("true"), 22), (json!(false), 22)] {
            let listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
            let port = listener.local_addr().unwrap().port();
            let resolver = Recorded(json!({}), Mutex::default());
            let config = json!({"vm_name": "vm", "insecure_no_tls": insecure});
            let target = Definition {
                protocol: "litevirt".to_owned(),
                endpoint: Some(format!("127.0.0.1:{port}")),
                config: config.as_object().unwrap().clone(),
                ..Definition::default()
            };
            // HTTP/2 begins with `PRI`, a TLS handshake with its record type.
            let console = async {
                let (mut stream, _) = listener.accept().await.unwrap();
                stream.read_u8().await.unwrap()
            };
            let opening = open(&target, false, &resolver);
            tokio::pin!(opening);
            let said = tokio::select! {
                said = console => said,
                opened = &mut opening => panic!("ended early: {}", opened.is_ok()),
            };
            assert_eq!(said, first, "{insecure}");
        }
    }
}
