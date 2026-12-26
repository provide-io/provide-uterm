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

use super::targets::scope_of;
use super::vnc_relay::{relay, Console, Viewer};
use crate::graphical::{
    parse_litevirt_endpoint, parse_rfb_endpoint, Definition, GraphicalError, Protocol, Registry,
};
use crate::pycompat::{parse_float, strip};
use crate::server::{
    log_info, log_warn, AppState, AuthPrincipal, HijackPath, QueryParams, WsUpgrade,
};
use crate::serverauth::{
    connector_addresses, Capability, EgressError, Principal, Resolver, Role, SystemResolver,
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
        let end = state.hub.registry().session_end(&worker_id);
        let dialled = tokio::select! {
            dialled = dial(&state, &principal, &target_id) => dialled,
            () = end.ended() => {
                reader.close(NORMAL, SESSION_ENDED).await;
                return;
            }
            _ = sender.has_ended() => Err(DialError::Refused("the viewer may look no more")),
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
        if let Err(error) = relay(&state, &viewer, &end, console, &sender, &mut reader).await {
            log_warn(&format!(
                "gui_vnc_relay_error worker_id={worker_id} error={error}"
            ));
        }
        let reason = if end.has_ended() {
            SESSION_ENDED
        } else {
            "eof"
        };
        reader.close(NORMAL, reason).await;
    })
}

/// Said when a console closes because its session was deleted.
const SESSION_ENDED: &str = "session ended";

/// Who may look: an operator who holds the session's lease, and of whom
/// `POST gui/attach` would take a console for this session.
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
    if lease
        .acquired_by
        .is_some_and(|holder| holder != principal.person())
    {
        return Err("hijack lease not owned by caller");
    }
    // The lease outlives the rights that it was taken by.
    let attach = Capability::GraphicalAttach;
    let session = state.drivable_session(principal, worker_id, Capability::SessionHijack);
    if !state.authz.has_capability(principal, attach).await || session.await.is_err() {
        return Err(INSUFFICIENT);
    }
    Ok(Viewer {
        worker_id: worker_id.to_owned(),
        hijack_id: hijack_id.to_owned(),
        subject: principal.subject_id.clone(),
        role,
    })
}

#[derive(Debug, thiserror::Error)]
enum DialError {
    #[error("{0}")]
    Refused(&'static str),
    #[error(transparent)]
    Target(#[from] GraphicalError),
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
        Some(Value::String(text)) => parse_float(text),
        Some(value) => value.as_f64(),
        None => None,
    };
    let seconds = given.filter(|seconds| *seconds > 0.0);
    let seconds = seconds.unwrap_or(CONNECT_TIMEOUT_S);
    Duration::from_secs_f64(seconds.min(MAX_CONNECT_TIMEOUT_S))
}

/// A console the caller may reach, and the addresses to reach it at.
struct Upstream {
    target: Definition,
    protocol: Protocol,
    host: String,
    port: u16,
    /// What the host resolved to, all of it checked. Nothing else is dialled.
    addresses: Vec<IpAddr>,
}

/// Finds the target among those of the caller's own tenant.
async fn locate(
    registry: Arc<dyn Registry>,
    principal: &Principal,
    target_id: &str,
    block_private: bool,
    resolver: &dyn Resolver,
) -> Result<Upstream, DialError> {
    if target_id.is_empty() {
        return Err(DialError::Refused("no target was named"));
    }
    let scope = scope_of(principal).ok_or(DialError::Refused("the caller has no tenant"))?;
    let id = target_id.to_owned();
    // It may do file I/O.
    let target = tokio::task::spawn_blocking(move || registry.get(&scope, &id)).await;
    let target = target.map_err(|_| DialError::Refused("the target registry failed"))??;
    let target = target.ok_or(DialError::Refused("the caller has no such target"))?;
    let endpoint = target.endpoint.as_deref();
    let (protocol, (host, port)) = match Protocol::parse(&target.protocol) {
        Some(Protocol::Rfb) => (Protocol::Rfb, parse_rfb_endpoint(endpoint)?),
        Some(Protocol::Litevirt) => (Protocol::Litevirt, parse_litevirt_endpoint(endpoint)?),
        Some(Protocol::Memory) | None => {
            return Err(DialError::Refused("the target is not a console"))
        }
    };
    let addresses = connector_addresses(&host, block_private, resolver).await?;
    Ok(Upstream {
        target,
        protocol,
        host,
        port,
        addresses,
    })
}

async fn dial(
    state: &AppState,
    principal: &Principal,
    target_id: &str,
) -> Result<Console, DialError> {
    let registry = Arc::clone(&state.graphical);
    let block_private = state.config.security.block_private_connector_targets;
    let upstream = locate(
        registry,
        principal,
        target_id,
        block_private,
        &SystemResolver,
    )
    .await?;
    let config = &upstream.target.config;
    if upstream.protocol == Protocol::Rfb {
        let dialled = timeout(connect_timeout(config), dial_rfb(&upstream));
        let late = |_| DialError::Refused("the console did not answer in time");
        return dialled.await.map_err(late)?;
    }
    let security = if switch(config, "insecure_no_tls") {
        // Refused unless the host is this one.
        LitevirtSecurity::InsecureLoopback
    } else {
        LitevirtSecurity::Tls
    };
    let vm_name = config.get("vm_name").and_then(Value::as_str);
    let (host, port) = (upstream.host.as_str(), upstream.port);
    let channel = dial_litevirt(host, &upstream.addresses, port, &security).await?;
    let console = open_proxy_vnc(channel, vm_name.unwrap_or_default()).await?;
    Ok(Console::litevirt(console))
}

async fn dial_rfb(upstream: &Upstream) -> Result<Console, DialError> {
    let config = &upstream.target.config;
    let addresses: Vec<SocketAddr> = upstream
        .addresses
        .iter()
        .map(|address| SocketAddr::new(*address, upstream.port))
        .collect();
    let stream = TcpStream::connect(addresses.as_slice()).await?;
    stream.set_nodelay(true)?;
    if !switch(config, "tls") && !switch(config, "ssl") {
        return Ok(Console::stream(stream));
    }
    let tls = crate::client::wsconn::tls_config()
        .map_err(|_| DialError::Refused("TLS is unavailable"))?;
    let name = ServerName::try_from(upstream.host.clone())
        .map_err(|_| DialError::Refused("the host has no name TLS could verify"))?;
    let connector = TlsConnector::from(Arc::clone(&tls));
    Ok(Console::stream(connector.connect(name, stream).await?))
}

#[cfg(test)]
mod tests {
    use std::io;
    use std::net::{IpAddr, SocketAddr};
    use std::sync::Arc;

    use async_trait::async_trait;
    use serde_json::{json, Value};

    use super::{connect_timeout, locate, switch, Duration, Principal, Resolver, Role};
    use crate::graphical::{Definition, InMemoryRegistry, Registry as _};

    struct Recorded(Value);

    #[async_trait]
    impl Resolver for Recorded {
        async fn resolve(&self, host: &str) -> io::Result<Vec<IpAddr>> {
            let found = self.0[host].as_array();
            let found = found.ok_or_else(|| io::Error::other("no such name"))?;
            Ok(found
                .iter()
                .map(|ip| ip.as_str().unwrap().parse().unwrap())
                .collect())
        }
    }

    /// The reference's corpus of what is dialled for whom.
    #[tokio::test]
    async fn only_ones_own_consoles_are_dialled() {
        let corpus: Value = serde_json::from_str(include_str!(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../provide-uterm-ts/testdata/security_connectors_golden.json"
        )))
        .unwrap();
        let corpus = &corpus["vnc_upstream"];
        let registry = Arc::new(InMemoryRegistry::new());
        for target in corpus["targets"].as_array().unwrap() {
            let text = |key: &str| target[key].as_str().unwrap_or_default();
            let definition = Definition {
                target_id: text("target_id").to_owned(),
                tenant_id: text("tenant_id").to_owned(),
                protocol: text("protocol").to_owned(),
                endpoint: target["endpoint"].as_str().map(str::to_owned),
                ..Definition::default()
            };
            registry.add_static(&definition).unwrap();
        }
        let resolver = Recorded(corpus["resolver"].clone());
        let cases = corpus["cases"].as_array().unwrap();
        assert_eq!(cases.len(), 15);
        for case in cases {
            let mut caller = Principal::new("alice", [Role::Operator]);
            caller.tenant_id = case["tenant"].as_str().map(str::to_owned);
            let id = case["target_id"].as_str().unwrap_or_default();
            let strict = case["block_private"] == true;
            let registry = Arc::<InMemoryRegistry>::clone(&registry);
            let found = locate(registry, &caller, id, strict, &resolver).await;
            let dialled = found.ok().map(|upstream| {
                let address = upstream.addresses[0];
                SocketAddr::new(address, upstream.port).to_string()
            });
            assert_eq!(case["dialled"], json!(dialled), "{case}");
        }
    }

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
