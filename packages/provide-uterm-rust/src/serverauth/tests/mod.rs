// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Shared pieces of the module's tests.

use std::io;
use std::net::IpAddr;
use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use axum::body::Bytes;
use axum::http::{HeaderMap, StatusCode, Uri};
use axum::response::{IntoResponse, Response};
use axum::Router;
use serde_json::{json, Map, Value};
use tokio::io::AsyncReadExt as _;
use tokio::net::{TcpListener, TcpStream};

use super::devidp::sign_hs256;
use super::egress::Resolver;
use super::principal::{AuditEvent, AuditHook};
use super::route::Egress;
use super::signing::build_webhook_signature;
use crate::hub::{ManualClock, SharedClock};
use crate::serverconfig::{
    AuthConfig, ConfigValue, ConnectionProfile, ConnectorTypes, Secret, SessionDefinition,
};

mod authorization;
mod confusion;
mod devidp;
mod egress;
mod identity;
mod jwks;
mod jwt_keys;
mod jwt_props;
mod limits;
pub(crate) mod proxy;
mod revocation;
mod route;
mod security;
mod signing;
mod startup;
mod webhook_authz;
mod webhook_governance;
mod webhook_idp;

pub(super) const NOW: f64 = 1_700_000_000.0;
pub(super) const NOW_S: i64 = 1_700_000_000;
pub(super) const KEY: &str = "a-shared-key-for-tests-of-32-bytes-or-more";

pub(super) fn clock() -> Arc<ManualClock> {
    let clock = ManualClock::new(NOW);
    clock.set_step(0.0);
    Arc::new(clock)
}

pub(super) fn shared(clock: &Arc<ManualClock>) -> SharedClock {
    clock.clone()
}

pub(super) fn jwt_config() -> AuthConfig {
    AuthConfig {
        mode: "jwt".to_owned(),
        jwt_public_key_pem: Some(Secret::from(KEY)),
        jwt_algorithms: vec!["HS256".to_owned()],
        jwt_issuer: "provide-uterm".to_owned(),
        jwt_audience: "provide-uterm-server".to_owned(),
        ..AuthConfig::default()
    }
}

/// Good claims with some replaced, or removed by `null`.
pub(super) fn claims(changes: Value) -> Map<String, Value> {
    let mut claims = super::object(json!({
        "sub": "user-1", "iss": "provide-uterm", "aud": "provide-uterm-server",
        "iat": NOW_S, "exp": NOW_S + 3600,
    }))
    .unwrap();
    for (name, value) in super::object(changes).unwrap() {
        if value.is_null() {
            claims.remove(&name);
        } else {
            claims.insert(name, value);
        }
    }
    claims
}

pub(super) fn token(changes: Value) -> String {
    sign_hs256(&claims(changes), KEY)
}

pub(super) type Events = Arc<Mutex<Vec<AuditEvent>>>;

pub(super) fn recorder() -> (AuditHook, Events) {
    let events = Events::default();
    let sink = events.clone();
    let hook: AuditHook = Arc::new(move |event| sink.lock().unwrap().push(event));
    (hook, events)
}

/// What the stub resolver answers: these addresses for any name, or an error.
pub(super) struct Fixed(pub(super) Option<Vec<IpAddr>>);

#[async_trait]
impl Resolver for Fixed {
    async fn resolve(&self, _host: &str) -> io::Result<Vec<IpAddr>> {
        self.0
            .clone()
            .ok_or_else(|| io::Error::other("no such host"))
    }
}

pub(super) fn found_at(address: &str) -> Egress {
    Egress::direct(Arc::new(Fixed(Some(vec![address.parse().unwrap()]))))
}

pub(super) fn nowhere() -> Egress {
    Egress::direct(Arc::new(Fixed(None)))
}

pub(super) fn loopback() -> Egress {
    found_at("127.0.0.1")
}

/// Serves `answer` on an ephemeral port and gives the URL.
pub(super) async fn serve<F>(answer: F) -> String
where
    F: Fn(&HeaderMap, &[u8]) -> Response + Clone + Send + Sync + 'static,
{
    let app = Router::new().fallback(move |_: Uri, headers: HeaderMap, body: Bytes| {
        let response = answer(&headers, &body);
        async move { response }
    });
    let listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
    let address = listener.local_addr().unwrap();
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    format!("http://{address}/hook")
}

/// An answer signed as of [`NOW`].
pub(super) fn signed(body: &Value) -> Response {
    signed_text(200, &body.to_string())
}

pub(super) fn signed_text(status: u16, body: &str) -> Response {
    signed_at(NOW_S, status, body)
}

/// An answer whose signer's clock says `at`.
pub(super) fn signed_at(at: i64, status: u16, body: &str) -> Response {
    let timestamp = at.to_string();
    let signature = build_webhook_signature(KEY, body.as_bytes(), &timestamp);
    (
        StatusCode::from_u16(status).unwrap(),
        [
            ("x-uterm-signature", signature),
            ("x-uterm-timestamp", timestamp),
        ],
        body.to_owned(),
    )
        .into_response()
}

pub(super) fn plain(status: u16, body: &str) -> Response {
    (StatusCode::from_u16(status).unwrap(), body.to_owned()).into_response()
}

pub(super) fn names(roles: &std::collections::BTreeSet<super::Role>) -> Vec<&'static str> {
    roles.iter().map(|role| role.as_str()).collect()
}

/// A session with this id and the defaults.
pub(super) fn session_named(id: &str) -> SessionDefinition {
    let session = ConfigValue::from(&json!({"session_id": id}));
    SessionDefinition::from_value(&session, &ConnectorTypes::default()).unwrap()
}

/// A connection profile with this id and owner.
pub(super) fn profile_of(id: &str, owner: &str) -> ConnectionProfile {
    let profile = json!({"profile_id": id, "owner": owner, "name": "n", "connector_type": "ssh",
        "created_at": 1.0, "updated_at": 1.0});
    ConnectionProfile::from_value(&ConfigValue::from(&profile)).unwrap()
}

/// The name a TLS client asks for, or the `Host` of a plain request, whichever
/// the first bytes to arrive hold.
pub(crate) async fn asked_of(listener: &TcpListener, tls: bool) -> String {
    let (stream, _) = listener.accept().await.unwrap();
    asked_on(stream, tls).await
}

pub(crate) async fn asked_on(mut stream: TcpStream, tls: bool) -> String {
    let mut acceptor = rustls::server::Acceptor::default();
    let mut heard = Vec::new();
    loop {
        let mut chunk = [0; 4096];
        let count = stream.read(&mut chunk).await.unwrap();
        assert!(count > 0, "the client went away");
        heard.extend_from_slice(&chunk[..count]);
        if tls {
            acceptor.read_tls(&mut &chunk[..count]).unwrap();
            if let Ok(Some(hello)) = acceptor.accept() {
                // There is none when an address was asked for.
                let hello = hello.client_hello();
                return hello.server_name().unwrap_or_default().to_owned();
            }
        } else if heard.ends_with(b"}")
            || (heard.starts_with(b"GET ") && heard.ends_with(b"\r\n\r\n"))
        {
            let head = String::from_utf8(heard).unwrap();
            let host = head.lines().find_map(|line| line.strip_prefix("host: "));
            return host.unwrap().to_owned();
        }
    }
}
