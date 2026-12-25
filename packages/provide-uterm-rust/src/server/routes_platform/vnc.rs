// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! `/worker/{worker_id}/hijack/{hijack_id}/gui/vnc`: a person's view of a
//! graphical console. The handshake is accepted before the caller is judged,
//! so that the reason for a refusal reaches the client.

use std::net::{IpAddr, SocketAddr};
use std::sync::Arc;
use std::time::Duration;

use axum::extract::State;
use axum::response::Response;
use serde_json::{Map, Value};
use tokio::net::TcpStream;
use tokio::time::timeout;
use tokio_rustls::rustls::pki_types::ServerName;
use tokio_rustls::TlsConnector;

use super::endpoint;
use super::targets::{registry, scope_of};
use super::vnc_relay::{relay, Console, Viewer};
use crate::graphical::{Definition, Protocol};
use crate::pycompat::strip;
use crate::server::{
    log_info, log_warn, AppState, AuthPrincipal, HijackPath, QueryParams, WsUpgrade,
};
use crate::serverauth::{
    assert_connector_target_allowed, Capability, EgressError, Principal, Resolver, Role,
    SystemResolver,
};
use crate::vnc::{dial_litevirt, open_proxy_vnc, LitevirtSecurity, VncError};

const POLICY: u16 = 1008;
const TRY_AGAIN: u16 = 1013;
const NORMAL: u16 = 1000;
/// How long a console may take to accept, unless its target says otherwise.
const CONNECT_TIMEOUT_S: f64 = 5.0;
/// The most a target may say.
const MAX_CONNECT_TIMEOUT_S: f64 = 60.0;

const INSUFFICIENT: &str = "insufficient privileges";
const NO_LEASE: &str = "invalid or expired hijack session";

pub(super) async fn connect(
    State(state): State<AppState>,
    HijackPath {
        worker_id,
        hijack_id,
    }: HijackPath,
    principal: AuthPrincipal,
    query: QueryParams,
    upgrade: WsUpgrade,
) -> Response {
    let target_id = query.raw("target_id").map(strip).unwrap_or_default();
    let target_id = target_id.to_owned();
    upgrade.accept(move |sender, mut reader| async move {
        let viewer = match authorize(&state, &principal, &worker_id, &hijack_id).await {
            Ok(viewer) => viewer,
            Err(reason) => {
                log_info(&format!(
                    "gui_vnc_denied worker_id={worker_id} reason={reason}"
                ));
                reader.close(POLICY, reason).await;
                return;
            }
        };
        let dialled = tokio::select! {
            dialled = dial(&state, &principal, &target_id) => dialled,
            // Nobody is left to show it to.
            () = state.stopping() => Err(DialError::Refused("the server is stopping")),
        };
        let console = match dialled {
            Ok(console) => console,
            Err(error) => {
                // The client is not told why: it could probe the network.
                log_warn(&format!(
                    "gui_vnc_upstream_unavailable worker_id={worker_id} error={error}"
                ));
                reader.close(TRY_AGAIN, "upstream unavailable").await;
                return;
            }
        };
        if let Err(error) = relay(&state, &viewer, console, &sender, &mut reader).await {
            log_warn(&format!(
                "gui_vnc_relay_error worker_id={worker_id} error={error}"
            ));
        }
        reader.close(NORMAL, "eof").await;
    })
}

/// Who may look: an operator who holds the session's lease and may take the
/// session over.
async fn authorize(
    state: &AppState,
    principal: &Principal,
    worker_id: &str,
    hijack_id: &str,
) -> Result<Viewer, &'static str> {
    let role = if principal.roles.contains(&Role::Admin) {
        "admin"
    } else if principal.roles.contains(&Role::Operator) {
        "operator"
    } else {
        return Err(INSUFFICIENT);
    };
    let lease = state.hub.get_rest_session(worker_id, hijack_id).await;
    let lease = lease.ok().flatten().ok_or(NO_LEASE)?;
    let subject = principal.subject_id.as_str();
    if lease.acquired_by.is_some_and(|holder| holder != subject) {
        return Err("hijack lease not owned by caller");
    }
    let session = state.mutable_session(principal, worker_id, Capability::GraphicalAttach);
    if session.await.is_err() {
        return Err(INSUFFICIENT);
    }
    Ok(Viewer {
        worker_id: worker_id.to_owned(),
        hijack_id: hijack_id.to_owned(),
        subject: subject.to_owned(),
        role,
    })
}

#[derive(Debug, thiserror::Error)]
enum DialError {
    #[error("{0}")]
    Refused(&'static str),
    #[error(transparent)]
    Egress(#[from] EgressError),
    #[error(transparent)]
    Io(#[from] std::io::Error),
    #[error(transparent)]
    Vnc(#[from] VncError),
}

/// A switch in a target's configuration, which may be spelled out.
fn switch(config: &Map<String, Value>, name: &str) -> bool {
    match config.get(name) {
        Some(Value::Bool(on)) => *on,
        Some(Value::Number(number)) => number.as_f64().is_some_and(|number| number != 0.0),
        Some(Value::String(text)) => {
            let text = strip(text).to_lowercase();
            matches!(text.as_str(), "1" | "true" | "yes" | "on")
        }
        _ => false,
    }
}

fn connect_timeout(config: &Map<String, Value>) -> Duration {
    let given = match config.get("connect_timeout_s") {
        Some(Value::String(text)) => strip(text).parse().ok(),
        Some(value) => value.as_f64(),
        None => None,
    };
    let seconds = given.filter(|seconds| *seconds > 0.0);
    let seconds = seconds.unwrap_or(CONNECT_TIMEOUT_S);
    Duration::from_secs_f64(seconds.min(MAX_CONNECT_TIMEOUT_S))
}

async fn dial(
    state: &AppState,
    principal: &Principal,
    target_id: &str,
) -> Result<Console, DialError> {
    if target_id.is_empty() {
        return Err(DialError::Refused("no target was named"));
    }
    let scope = scope_of(principal).ok_or(DialError::Refused("the caller has no tenant"))?;
    let id = target_id.to_owned();
    let target = registry(state, move |registry| registry.get(&scope, &id)).await;
    let target = target.map_err(|_| DialError::Refused("the target registry failed"))?;
    let target = target.ok_or(DialError::Refused("the caller has no such target"))?;
    let address = endpoint::of(&target);
    let (host, port) = address.ok_or(DialError::Refused("the target has no usable endpoint"))?;
    let addresses = allowed_addresses(state, host).await?;
    match Protocol::parse(&target.protocol) {
        Some(Protocol::Rfb) => {
            let limit = connect_timeout(&target.config);
            let dialled = timeout(limit, dial_rfb(&target, host, port, &addresses));
            let late = |_| DialError::Refused("the console did not answer in time");
            dialled.await.map_err(late)?
        }
        Some(Protocol::Litevirt) => {
            let security = if switch(&target.config, "insecure_no_tls") {
                // Refused unless the host is this one.
                LitevirtSecurity::InsecureLoopback
            } else {
                LitevirtSecurity::Tls
            };
            let vm_name = target.config.get("vm_name").and_then(Value::as_str);
            let channel = dial_litevirt(host, port, &security).await?;
            let console = open_proxy_vnc(channel, vm_name.unwrap_or_default()).await?;
            Ok(Console::litevirt(console))
        }
        Some(Protocol::Memory) | None => Err(DialError::Refused("the target is not a console")),
    }
}

/// Addresses found once, so that the ones checked are the ones dialled.
struct Found(Vec<IpAddr>);

#[async_trait::async_trait]
impl Resolver for Found {
    async fn resolve(&self, _: &str) -> std::io::Result<Vec<IpAddr>> {
        Ok(self.0.clone())
    }
}

async fn allowed_addresses(state: &AppState, host: &str) -> Result<Vec<IpAddr>, DialError> {
    let found = Found(match host.parse() {
        Ok(address) => vec![address],
        Err(_) => SystemResolver.resolve(host).await?,
    });
    let block_private = state.config.security.block_private_connector_targets;
    assert_connector_target_allowed(host, block_private, &found).await?;
    Ok(found.0)
}

async fn dial_rfb(
    target: &Definition,
    host: &str,
    port: u16,
    addresses: &[IpAddr],
) -> Result<Console, DialError> {
    let addresses: Vec<SocketAddr> = addresses
        .iter()
        .map(|address| SocketAddr::new(*address, port))
        .collect();
    let stream = TcpStream::connect(addresses.as_slice()).await?;
    stream.set_nodelay(true)?;
    if !switch(&target.config, "tls") && !switch(&target.config, "ssl") {
        return Ok(Console::stream(stream));
    }
    let tls = crate::client::wsconn::tls_config()
        .map_err(|_| DialError::Refused("TLS is unavailable"))?;
    let name = ServerName::try_from(host.to_owned())
        .map_err(|_| DialError::Refused("the host has no name TLS could verify"))?;
    let connector = TlsConnector::from(Arc::clone(&tls));
    Ok(Console::stream(connector.connect(name, stream).await?))
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::{connect_timeout, switch, Duration};

    #[test]
    fn switches_and_timeouts_are_read_leniently() {
        let config = json!({
            "a": true, "b": "Yes ", "c": 1, "d": "on",
            "e": false, "f": "off", "g": 0, "h": null, "i": [1], "j": "maybe",
        });
        let config = config.as_object().unwrap();
        for on in ["a", "b", "c", "d"] {
            assert!(switch(config, on), "{on}");
        }
        for off in ["e", "f", "g", "h", "i", "j", "missing"] {
            assert!(!switch(config, off), "{off}");
        }
        for (given, seconds) in [
            (json!(2), 2.0),
            (json!("0.5"), 0.5),
            (json!(0), 5.0),
            (json!(-1), 5.0),
            (json!("nan"), 5.0),
            (json!("inf"), 60.0),
            (json!(1e300), 60.0),
            (json!([]), 5.0),
        ] {
            let config = json!({"connect_timeout_s": given});
            let read = connect_timeout(config.as_object().unwrap());
            assert_eq!(read, Duration::from_secs_f64(seconds), "{given}");
        }
    }
}
