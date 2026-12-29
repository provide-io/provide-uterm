// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Real gRPC: a litevirt server on a loopback port.

use std::net::{IpAddr, Ipv4Addr};
use std::pin::Pin;
use std::sync::Arc;
use std::time::Duration;

use futures_util::Stream;
use rcgen::{BasicConstraints, CertificateParams, ExtendedKeyUsagePurpose, IsCa, Issuer, KeyPair};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::mpsc;
use tonic::body::Body;
use tonic::codegen::http::Request as HttpRequest;
use tonic::transport::server::TcpIncoming;
use tonic::transport::{Channel, Server};
use tonic::{Request, Response, Status, Streaming};
use tower::util::MapRequestLayer;

use super::super::gen::litevirt_v1::VncData;
use super::super::gen::litevirt_v1_server::lite_virt_server::{LiteVirt, LiteVirtServer};
use super::super::{dial_litevirt, LitevirtAiClient, LitevirtSecurity, VncError};
use super::support::{handshake, raw_update};
use crate::gui::GraphicalSession;

const LOOPBACK: &str = "127.0.0.1";
const HERE: IpAddr = IpAddr::V4(Ipv4Addr::LOCALHOST);
/// A VM the fake refuses to open.
pub(super) const MISSING_VM: &str = "missing";

/// One `ProxyVNC` call, as the server sees it.
pub(super) struct Call {
    pub(super) vm_name: String,
    pub(super) from_client: Streaming<VncData>,
    pub(super) to_client: mpsc::Sender<Result<VncData, Status>>,
}

impl Call {
    pub(super) async fn say(&self, data: &[u8]) {
        let data = data.to_vec().into();
        self.to_client.send(Ok(VncData { data })).await.unwrap();
    }

    /// The client's next message, or `None` once it has gone.
    pub(super) async fn hear(&mut self) -> Option<Vec<u8>> {
        let message = self.from_client.message().await.ok()??;
        Some(message.data.to_vec())
    }
}

struct Fake(mpsc::UnboundedSender<Call>);

#[tonic::async_trait]
impl LiteVirt for Fake {
    type ProxyVNCStream = Pin<Box<dyn Stream<Item = Result<VncData, Status>> + Send>>;

    async fn proxy_vnc(
        &self,
        request: Request<Streaming<VncData>>,
    ) -> Result<Response<Self::ProxyVNCStream>, Status> {
        let name = request.metadata().get("x-vm-name");
        let vm_name = name.unwrap().to_str().unwrap().to_owned();
        if vm_name == MISSING_VM {
            return Err(Status::not_found("no such vm"));
        }
        let (to_client, mut queue) = mpsc::channel(4);
        let call = Call {
            vm_name,
            from_client: request.into_inner(),
            to_client,
        };
        self.0.send(call).ok().unwrap();
        let out = futures_util::stream::poll_fn(move |cx| queue.poll_recv(cx));
        Ok(Response::new(Box::pin(out)))
    }
}

/// Start a server; its calls arrive on the receiver.
async fn serve() -> (u16, mpsc::UnboundedReceiver<Call>) {
    let (port, calls, _asked) = serve_and_tell().await;
    (port, calls)
}

/// [`serve`], which also tells for whom each request is.
async fn serve_and_tell() -> (
    u16,
    mpsc::UnboundedReceiver<Call>,
    mpsc::UnboundedReceiver<String>,
) {
    let (tell, asked) = mpsc::unbounded_channel();
    let listener = TcpListener::bind((LOOPBACK, 0)).await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let (sender, calls) = mpsc::unbounded_channel();
    let serving = Server::builder()
        .layer(MapRequestLayer::new(move |request: HttpRequest<Body>| {
            let authority = request.uri().authority().map(ToString::to_string);
            // Most tests do not listen.
            let _ = tell.send(authority.unwrap_or_default());
            request
        }))
        .add_service(LiteVirtServer::new(Fake(sender)))
        .serve_with_incoming(TcpIncoming::from(listener));
    tokio::spawn(serving);
    (port, calls, asked)
}

/// Terminate TLS in front of `upstream`, offering `alpn`. Returns the port
/// and the PEM of the CA that signed the certificate.
async fn terminate_tls(upstream: u16, alpn: &[u8]) -> (u16, String) {
    terminate_tls_of(LOOPBACK, upstream, alpn).await
}

/// [`terminate_tls`] with a certificate for `name`.
async fn terminate_tls_of(name: &str, upstream: u16, alpn: &[u8]) -> (u16, String) {
    let ca_key = KeyPair::generate().unwrap();
    let mut ca = CertificateParams::default();
    ca.is_ca = IsCa::Ca(BasicConstraints::Unconstrained);
    let ca_pem = ca.self_signed(&ca_key).unwrap().pem();
    let key = KeyPair::generate().unwrap();
    let mut leaf = CertificateParams::new([name.to_owned()]).unwrap();
    leaf.extended_key_usages = vec![ExtendedKeyUsagePurpose::ServerAuth];
    let leaf = leaf.signed_by(&key, &Issuer::new(ca, ca_key)).unwrap();

    let provider = Arc::new(rustls::crypto::aws_lc_rs::default_provider());
    let mut config = rustls::ServerConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()
        .unwrap()
        .with_no_client_auth()
        .with_single_cert(vec![leaf.der().clone()], key.into())
        .unwrap();
    config.alpn_protocols = vec![alpn.to_vec()];
    let acceptor = tokio_rustls::TlsAcceptor::from(Arc::new(config));
    let listener = TcpListener::bind((LOOPBACK, 0)).await.unwrap();
    let port = listener.local_addr().unwrap().port();
    tokio::spawn(async move {
        while let Ok((socket, _)) = listener.accept().await {
            // Refused handshakes are what some tests are about.
            if let Ok(mut tls) = acceptor.accept(socket).await {
                let mut plain = TcpStream::connect((LOOPBACK, upstream)).await.unwrap();
                tokio::spawn(async move {
                    let _ = tokio::io::copy_bidirectional(&mut tls, &mut plain).await;
                });
            }
        }
    });
    (port, ca_pem)
}

pub(super) async fn plaintext() -> (Channel, mpsc::UnboundedReceiver<Call>) {
    let (port, calls) = serve().await;
    let channel = dial_litevirt(LOOPBACK, &[HERE], port, &LitevirtSecurity::InsecureLoopback)
        .await
        .unwrap();
    (channel, calls)
}

#[tokio::test]
async fn a_console_over_grpc() {
    let (channel, mut calls) = plaintext().await;
    let client = LitevirtAiClient::connect(channel, "vm1").await.unwrap();
    let mut call = calls.recv().await.unwrap();
    assert_eq!(call.vm_name, "vm1");

    let server = async {
        // Split without regard to message boundaries.
        for chunk in handshake(2, 2).chunks(5) {
            call.say(chunk).await;
        }
        client.wait_ready(Duration::from_secs(10)).await.unwrap();
        client.inject_key(0x61, true).unwrap();
        call.say(&raw_update([0, 0, 2, 2], &[1; 16])).await;
        let mut heard = Vec::new();
        // Version, security, ClientInit, setup, two update requests, a key.
        while heard.len() < 7 {
            heard.push(call.hear().await.unwrap());
        }
        client.close().unwrap();
        heard
    };
    let (ended, heard) = tokio::join!(client.run_handshake_and_loop(), server);
    assert!(matches!(*ended, VncError::Closed));
    assert!(heard.contains(&vec![4, 1, 0, 0, 0, 0, 0, 0x61]));
    assert_eq!(
        client.screenshot().unwrap().pixels(),
        [1, 1, 1, 255].repeat(4)
    );
    // Closing released the stream.
    assert_eq!(call.hear().await, None);
}

#[tokio::test]
async fn streams_that_cannot_be_opened() {
    let (channel, _calls) = plaintext().await;
    let err = LitevirtAiClient::connect(channel.clone(), MISSING_VM).await;
    assert!(err.unwrap_err().to_string().contains("no such vm"));
    let err = LitevirtAiClient::connect(channel, "bad\nname").await;
    assert!(matches!(err, Err(VncError::InvalidParameter(_))));
}

#[tokio::test]
async fn endpoints_are_validated() {
    for (host, port) in [
        ("", 1),
        (LOOPBACK, 0),
        ("user@host", 1),
        ("host/path", 1),
        ("host?q", 1),
        ("ho st", 1),
    ] {
        for security in [LitevirtSecurity::Tls, LitevirtSecurity::InsecureLoopback] {
            let err = dial_litevirt(host, &[HERE], port, &security)
                .await
                .unwrap_err();
            assert!(matches!(err, VncError::InvalidParameter(_)), "{host}");
        }
    }
    let err = dial_litevirt(LOOPBACK, &[], 1, &LitevirtSecurity::Tls).await;
    assert!(matches!(err, Err(VncError::InvalidParameter(_))));
    // Plaintext never leaves the machine (addresses from TEST-NET-1 and the
    // documentation prefix).
    // Neither does a name that was resolved to them.
    for (host, address) in [
        ("192.0.2.1", "192.0.2.1"),
        ("2001:db8::1", "2001:db8::1"),
        ("[2001:db8::1]", "2001:db8::1"),
        ("0.0.0.0", "0.0.0.0"),
        ("localhost", "192.0.2.1"),
    ] {
        let addresses = [HERE, address.parse().unwrap()];
        let security = LitevirtSecurity::InsecureLoopback;
        let err = dial_litevirt(host, &addresses, 1, &security).await;
        assert!(err
            .unwrap_err()
            .to_string()
            .contains("only allowed for loopback"));
    }
}

#[tokio::test]
async fn tls_is_verified_by_default() {
    let (upstream, mut calls) = serve().await;
    let (port, ca) = terminate_tls(upstream, b"h2").await;

    let untrusted = dial_litevirt(LOOPBACK, &[HERE], port, &LitevirtSecurity::default()).await;
    let err = untrusted.unwrap_err().to_string();
    assert!(err.contains("certificate"), "{err}");

    let security = LitevirtSecurity::TlsWithCa(ca.clone());
    let channel = dial_litevirt(LOOPBACK, &[HERE], port, &security)
        .await
        .unwrap();
    let _client = LitevirtAiClient::connect(channel, "vm1").await.unwrap();
    assert_eq!(calls.recv().await.unwrap().vm_name, "vm1");

    // Trusting the CA does not excuse a certificate for another name.
    let elsewhere = dial_litevirt("localhost", &[HERE], port, &security).await;
    let err = elsewhere.unwrap_err().to_string();
    assert!(err.contains("certificate"), "{err}");

    // Plaintext to a TLS port fails rather than falling back.
    let plain = dial_litevirt(LOOPBACK, &[HERE], port, &LitevirtSecurity::InsecureLoopback).await;
    if let Ok(channel) = plain {
        assert!(LitevirtAiClient::connect(channel, "vm1").await.is_err());
    }
}

#[tokio::test]
async fn tls_without_http2_is_refused() {
    let (upstream, _calls) = serve().await;
    let (port, ca) = terminate_tls(upstream, b"http/1.1").await;
    let security = LitevirtSecurity::TlsWithCa(ca);
    assert!(dial_litevirt(LOOPBACK, &[HERE], port, &security)
        .await
        .is_err());
}

#[tokio::test]
async fn ca_bundles_are_validated() {
    let garbled = "-----BEGIN CERTIFICATE-----\n!\n-----END CERTIFICATE-----\n";
    for pem in ["", "not pem", garbled] {
        let security = LitevirtSecurity::TlsWithCa(pem.to_owned());
        let err = dial_litevirt(LOOPBACK, &[HERE], 1, &security)
            .await
            .unwrap_err();
        assert!(matches!(err, VncError::InvalidParameter(_)), "{pem}: {err}");
    }
}

/// A colon in the address would else be taken for the one before the port.
#[tokio::test]
async fn an_ipv6_address_stands_in_brackets_in_the_authority() {
    for (name, shown) in [
        ("2001:db8::1", "[2001:db8::1]"),
        ("127.0.0.1", "127.0.0.1"),
        ("vm.example", "vm.example"),
    ] {
        let (upstream, _calls, mut asked) = serve_and_tell().await;
        let (port, ca) = terminate_tls_of(name, upstream, b"h2").await;
        let security = LitevirtSecurity::TlsWithCa(ca);
        // The name only says who it is; the address was looked up before.
        let channel = dial_litevirt(name, &[HERE], port, &security).await.unwrap();
        let _refused = LitevirtAiClient::connect(channel, MISSING_VM).await;
        let asked = asked.recv().await.unwrap();
        assert_eq!(asked, format!("{shown}:{port}"));
    }
}
