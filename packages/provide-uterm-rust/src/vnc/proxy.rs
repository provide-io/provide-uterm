// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! The litevirt `ProxyVNC` stream as a pair of byte streams.

use std::future::Future;
use std::io;
use std::net::{IpAddr, Ipv6Addr, SocketAddr};
use std::pin::Pin;
use std::sync::Arc;
use std::task::{ready, Context, Poll};
use std::time::Duration;

use bytes::Bytes;
use futures_util::{Stream, StreamExt};
use hyper_util::rt::TokioIo;
use rustls::pki_types::pem::PemObject as _;
use rustls::pki_types::{CertificateDer, ServerName};
use rustls::ClientConfig;
use rustls_platform_verifier::Verifier;
use tokio::io::AsyncWrite;
use tokio::net::TcpStream;
use tokio::sync::mpsc;
use tokio::time::timeout;
use tokio_rustls::client::TlsStream;
use tokio_rustls::TlsConnector;
use tokio_util::sync::PollSender;
use tonic::codegen::http::Uri;
use tonic::codegen::Service;
use tonic::metadata::MetadataValue;
use tonic::transport::{Channel, Endpoint};

use super::error::VncError;
use super::gen::litevirt_v1::lite_virt_client::LiteVirtClient;
use super::gen::litevirt_v1::VncData;

/// The ALPN name of HTTP/2, the only protocol gRPC speaks.
const ALPN_H2: &[u8] = b"h2";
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
    /// TLS, verified as the platform verifies it.
    #[default]
    Tls,
    /// The same, also trusting the CA certificates in this PEM bundle.
    TlsWithCa(String),
    /// Plaintext, refused unless every address of the host is loopback.
    InsecureLoopback,
}

/// Connect to a litevirt endpoint.
///
/// The caller has resolved `host` to `addresses` and decided that they may be
/// dialled. Nothing else is: the name only identifies the server.
///
/// # Errors
/// [`VncError::InvalidParameter`] for a malformed host or CA bundle, port 0,
/// no address, or plaintext to one that is not loopback; [`VncError::Litevirt`] or
/// [`VncError::Timeout`] when the connection or its verification fails.
pub async fn dial_litevirt(
    host: &str,
    addresses: &[IpAddr],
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
    if host.is_empty() || addresses.is_empty() || port == 0 || !host.bytes().all(safe) {
        return Err(VncError::InvalidParameter("litevirt endpoint".to_owned()));
    }
    let tls = match security {
        LitevirtSecurity::Tls => tls_config(None)?,
        LitevirtSecurity::TlsWithCa(pem) => tls_config(Some(pem))?,
        LitevirtSecurity::InsecureLoopback => return dial_loopback(addresses, port).await,
    };
    let connector = TlsDialer {
        host: host.to_owned(),
        addresses: sockets(addresses, port),
        tls: TlsConnector::from(Arc::new(tls)),
    };
    let endpoint = endpoint(format!("https://{authority}"))?;
    connected(endpoint.connect_with_connector(connector)).await
}

/// The crate's TLS configuration for HTTP/2, also trusting the CA
/// certificates in `extra_ca` if given.
fn tls_config(extra_ca: Option<&str>) -> Result<ClientConfig, VncError> {
    let shared = crate::client::wsconn::tls_config().map_err(|err| litevirt(&err))?;
    let mut config = ClientConfig::clone(&shared);
    config.alpn_protocols = vec![ALPN_H2.to_vec()];
    if let Some(pem) = extra_ca {
        let bad = || VncError::InvalidParameter("litevirt CA certificate".to_owned());
        let roots: Vec<_> = CertificateDer::pem_slice_iter(pem.as_bytes())
            .collect::<Result<_, _>>()
            .map_err(|_| bad())?;
        if roots.is_empty() {
            return Err(bad());
        }
        // The platform's own verification, with more to trust.
        let provider = Arc::clone(config.crypto_provider());
        let verifier = Verifier::new_with_extra_roots(roots, provider).map_err(|_| bad())?;
        config
            .dangerous()
            .set_certificate_verifier(Arc::new(verifier));
    }
    Ok(config)
}

/// Opens verified TLS connections for tonic, which cannot be given a rustls
/// configuration to do it with.
struct TlsDialer {
    host: String,
    addresses: Vec<SocketAddr>,
    tls: TlsConnector,
}

impl Service<Uri> for TlsDialer {
    type Response = TokioIo<TlsStream<TcpStream>>;
    type Error = io::Error;
    type Future = Pin<Box<dyn Future<Output = io::Result<Self::Response>> + Send>>;

    fn poll_ready(&mut self, _cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Poll::Ready(Ok(()))
    }

    fn call(&mut self, _uri: Uri) -> Self::Future {
        let (host, addresses) = (self.host.clone(), self.addresses.clone());
        let tls = self.tls.clone();
        Box::pin(async move {
            let name = ServerName::try_from(host).map_err(io::Error::other)?;
            let stream = TcpStream::connect(addresses.as_slice()).await?;
            stream.set_nodelay(true)?;
            let stream = tls.connect(name, stream).await?;
            if stream.get_ref().1.alpn_protocol() != Some(ALPN_H2) {
                return Err(io::Error::other("the server does not speak HTTP/2"));
            }
            Ok(TokioIo::new(stream))
        })
    }
}

fn sockets(addresses: &[IpAddr], port: u16) -> Vec<SocketAddr> {
    let addresses = addresses.iter();
    addresses.map(|ip| SocketAddr::new(*ip, port)).collect()
}

async fn dial_loopback(addresses: &[IpAddr], port: u16) -> Result<Channel, VncError> {
    if !addresses.iter().copied().all(is_loopback) {
        return Err(VncError::InvalidParameter(
            "plaintext litevirt is only allowed for loopback endpoints".to_owned(),
        ));
    }
    let mut last = VncError::Timeout("litevirt connect");
    for addr in sockets(addresses, port) {
        match connected(endpoint(format!("http://{addr}"))?.connect()).await {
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

async fn connected(
    connecting: impl Future<Output = Result<Channel, tonic::transport::Error>>,
) -> Result<Channel, VncError> {
    timeout(CONNECT_TIMEOUT, connecting)
        .await
        .map_err(|_| VncError::Timeout("litevirt connect"))?
        .map_err(|err| litevirt(&err))
}

fn litevirt(err: &(dyn std::error::Error + 'static)) -> VncError {
    VncError::Litevirt(crate::client::error_chain(err))
}

/// Chunks of a console's output, never empty of meaning: a gRPC failure is an
/// error, the end of the stream is the end.
pub(crate) type ProxyReader = Pin<Box<dyn Stream<Item = io::Result<Bytes>> + Send>>;

/// The console's input. One write is one `VNCData`, so messages written whole
/// are never split, whoever else writes.
#[derive(Clone)]
pub(crate) struct ProxyWriter(PollSender<VncData>);

/// Open the console of `vm_name`.
pub(crate) async fn open_proxy_vnc(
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
