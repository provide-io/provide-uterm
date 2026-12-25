// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Real gRPC: a litevirt server on a loopback port.

use std::pin::Pin;
use std::time::Duration;

use futures_util::Stream;
use tokio::net::TcpListener;
use tokio::sync::mpsc;
use tonic::transport::server::TcpIncoming;
use tonic::transport::{Channel, Identity, Server, ServerTlsConfig};
use tonic::{Request, Response, Status, Streaming};

use super::super::gen::litevirt_v1::VncData;
use super::super::gen::litevirt_v1_server::lite_virt_server::{LiteVirt, LiteVirtServer};
use super::super::{dial_litevirt, LitevirtAiClient, LitevirtSecurity, VncError};
use super::support::{handshake, raw_update};
use crate::gui::GraphicalSession;

const LOOPBACK: &str = "127.0.0.1";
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
async fn serve(tls: Option<ServerTlsConfig>) -> (u16, mpsc::UnboundedReceiver<Call>) {
    let listener = TcpListener::bind((LOOPBACK, 0)).await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let (sender, calls) = mpsc::unbounded_channel();
    let mut server = Server::builder();
    if let Some(tls) = tls {
        server = server.tls_config(tls).unwrap();
    }
    let serving = server
        .add_service(LiteVirtServer::new(Fake(sender)))
        .serve_with_incoming(TcpIncoming::from(listener));
    tokio::spawn(serving);
    (port, calls)
}

pub(super) async fn plaintext() -> (Channel, mpsc::UnboundedReceiver<Call>) {
    let (port, calls) = serve(None).await;
    let channel = dial_litevirt(LOOPBACK, port, &LitevirtSecurity::InsecureLoopback)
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
            let err = dial_litevirt(host, port, &security).await.unwrap_err();
            assert!(matches!(err, VncError::InvalidParameter(_)), "{host}");
        }
    }
    // Plaintext never leaves the machine (addresses from TEST-NET-1 and the
    // documentation prefix).
    for host in ["192.0.2.1", "2001:db8::1", "[2001:db8::1]", "0.0.0.0"] {
        let err = dial_litevirt(host, 1, &LitevirtSecurity::InsecureLoopback).await;
        assert!(err
            .unwrap_err()
            .to_string()
            .contains("only allowed for loopback"));
    }
}

#[tokio::test]
async fn tls_is_verified_by_default() {
    let signed = rcgen::generate_simple_self_signed(vec![LOOPBACK.to_owned()]).unwrap();
    let pem = signed.cert.pem();
    let identity = Identity::from_pem(&pem, signed.signing_key.serialize_pem());
    let (port, mut calls) = serve(Some(ServerTlsConfig::new().identity(identity))).await;

    let untrusted = dial_litevirt(LOOPBACK, port, &LitevirtSecurity::default()).await;
    let err = untrusted.unwrap_err().to_string();
    assert!(err.contains("certificate"), "{err}");

    let security = LitevirtSecurity::TlsWithRoots(pem);
    let channel = dial_litevirt(LOOPBACK, port, &security).await.unwrap();
    let _client = LitevirtAiClient::connect(channel, "vm1").await.unwrap();
    assert_eq!(calls.recv().await.unwrap().vm_name, "vm1");

    // Plaintext to a TLS port fails rather than falling back.
    let plain = dial_litevirt(LOOPBACK, port, &LitevirtSecurity::InsecureLoopback).await;
    if let Ok(channel) = plain {
        assert!(LitevirtAiClient::connect(channel, "vm1").await.is_err());
    }
}
