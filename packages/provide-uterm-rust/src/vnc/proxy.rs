// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! The litevirt `ProxyVNC` stream as a pair of byte streams.

use std::io;
use std::net::{IpAddr, Ipv6Addr};
use std::pin::Pin;
use std::task::{ready, Context, Poll};
use std::time::Duration;

use bytes::Bytes;
use futures_util::{Stream, StreamExt};
use tokio::io::AsyncWrite;
use tokio::sync::mpsc;
use tokio::time::timeout;
use tokio_util::sync::PollSender;
use tonic::metadata::MetadataValue;
use tonic::transport::{Certificate, Channel, ClientTlsConfig, Endpoint};

use super::error::{Step, VncError};
use super::gen::litevirt_v1::lite_virt_client::LiteVirtClient;
use super::gen::litevirt_v1::VncData;

/// How long reaching litevirt, or opening a stream on it, may take.
const CONNECT_TIMEOUT: Duration = Duration::from_secs(15);
/// Metadata key naming the VM whose console is wanted.
const VM_NAME_KEY: &str = "x-vm-name";
/// RFB messages queued ahead of the gRPC stream.
const SEND_QUEUE: usize = 64;

/// How a litevirt connection is protected.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
#[non_exhaustive]
pub enum LitevirtSecurity {
    /// TLS, verified against the system's roots.
    #[default]
    Tls,
    /// TLS, verified against this PEM bundle alone.
    TlsWithRoots(String),
    /// Plaintext, refused unless every address of the host is loopback.
    InsecureLoopback,
}

/// Connect to a litevirt endpoint.
///
/// The caller decides whether `host` may be dialled at all.
///
/// # Errors
/// [`VncError::InvalidParameter`] for a malformed host, port 0, or plaintext
/// to a host that is not loopback; [`VncError::Litevirt`] or
/// [`VncError::Timeout`] when the connection or its verification fails.
pub async fn dial_litevirt(
    host: &str,
    port: u16,
    security: &LitevirtSecurity,
) -> Result<Channel, VncError> {
    let host = host.trim_start_matches('[').trim_end_matches(']');
    let authority = match host.parse::<Ipv6Addr>() {
        Ok(ip) => format!("[{ip}]:{port}"),
        Err(_) => format!("{host}:{port}"),
    };
    // The host becomes part of a URI, so nothing that could end the authority
    // or add user info may pass.
    let safe = |b: u8| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-' | b'_' | b':');
    if host.is_empty() || port == 0 || !host.bytes().all(safe) {
        return Err(VncError::InvalidParameter("litevirt endpoint".to_owned()));
    }
    let tls = match security {
        LitevirtSecurity::Tls => ClientTlsConfig::new().with_native_roots(),
        LitevirtSecurity::TlsWithRoots(pem) => {
            ClientTlsConfig::new().ca_certificate(Certificate::from_pem(pem))
        }
        LitevirtSecurity::InsecureLoopback => return dial_loopback(host, port).await,
    };
    let endpoint = endpoint(format!("https://{authority}"))?
        .tls_config(tls)
        .map_err(|err| litevirt(&err))?;
    connect(&endpoint).await
}

/// Resolve once, check every address, and dial the checked addresses — so a
/// name cannot be loopback for the check and something else for the dial.
async fn dial_loopback(host: &str, port: u16) -> Result<Channel, VncError> {
    const STEP: &str = "litevirt lookup";
    let addrs: Vec<_> = timeout(CONNECT_TIMEOUT, tokio::net::lookup_host((host, port)))
        .await
        .map_err(|_| VncError::Timeout(STEP))?
        .step(STEP)?
        .collect();
    if addrs.is_empty() || !addrs.iter().all(|addr| is_loopback(addr.ip())) {
        return Err(VncError::InvalidParameter(
            "plaintext litevirt is only allowed for loopback endpoints".to_owned(),
        ));
    }
    let mut last = VncError::Timeout(STEP);
    for addr in addrs {
        match connect(&endpoint(format!("http://{addr}"))?).await {
            Ok(channel) => return Ok(channel),
            Err(err) => last = err,
        }
    }
    Err(last)
}

fn is_loopback(ip: IpAddr) -> bool {
    ip.to_canonical().is_loopback()
}

fn endpoint(uri: String) -> Result<Endpoint, VncError> {
    Ok(Endpoint::from_shared(uri)
        .map_err(|err| litevirt(&err))?
        .connect_timeout(CONNECT_TIMEOUT))
}

async fn connect(endpoint: &Endpoint) -> Result<Channel, VncError> {
    timeout(CONNECT_TIMEOUT, endpoint.connect())
        .await
        .map_err(|_| VncError::Timeout("litevirt connect"))?
        .map_err(|err| litevirt(&err))
}

/// An error with its causes, which tonic keeps out of the top message.
fn litevirt(err: &dyn std::error::Error) -> VncError {
    let mut text = err.to_string();
    let mut source = err.source();
    while let Some(cause) = source {
        text = format!("{text}: {cause}");
        source = cause.source();
    }
    VncError::Litevirt(text)
}

/// Chunks of a console's output, never empty of meaning: a gRPC failure is an
/// error, the end of the stream is the end.
pub(super) type ProxyReader = Pin<Box<dyn Stream<Item = io::Result<Bytes>> + Send>>;

/// The console's input. One write is one `VNCData`, so messages written whole
/// are never split, whoever else writes.
#[derive(Clone)]
pub(super) struct ProxyWriter(PollSender<VncData>);

/// Open the console of `vm_name`.
pub(super) async fn open_proxy_vnc(
    channel: Channel,
    vm_name: &str,
) -> Result<(ProxyReader, ProxyWriter), VncError> {
    let vm_name = MetadataValue::try_from(vm_name)
        .map_err(|_| VncError::InvalidParameter("vm name".to_owned()))?;
    let (sender, mut queue) = mpsc::channel(SEND_QUEUE);
    let outgoing = futures_util::stream::poll_fn(move |cx| queue.poll_recv(cx));
    let mut request = tonic::Request::new(outgoing);
    request.metadata_mut().insert(VM_NAME_KEY, vm_name);

    let mut client = LiteVirtClient::new(channel);
    let response = timeout(CONNECT_TIMEOUT, client.proxy_vnc(request))
        .await
        .map_err(|_| VncError::Timeout("litevirt ProxyVNC"))?
        .map_err(|status| litevirt(&status))?;
    let reader = response
        .into_inner()
        .map(|item| item.map(|chunk| chunk.data).map_err(io::Error::other));
    Ok((Box::pin(reader), ProxyWriter(PollSender::new(sender))))
}

impl AsyncWrite for ProxyWriter {
    fn poll_write(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &[u8],
    ) -> Poll<io::Result<usize>> {
        let gone = |_| io::Error::from(io::ErrorKind::BrokenPipe);
        ready!(self.0.poll_reserve(cx)).map_err(gone)?;
        let data = Bytes::copy_from_slice(buf);
        self.0.send_item(VncData { data }).map_err(gone)?;
        Poll::Ready(Ok(buf.len()))
    }

    fn poll_flush(self: Pin<&mut Self>, _cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Poll::Ready(Ok(()))
    }

    fn poll_shutdown(mut self: Pin<&mut Self>, _cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        self.0.close();
        Poll::Ready(Ok(()))
    }
}
