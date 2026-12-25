// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! The connection under a tunnel's WebSocket: straight to its server, or
//! through the egress proxy.

use std::net::{IpAddr, SocketAddr};

use base64::Engine as _;
use percent_encoding::percent_decode_str;
use tokio::io::{AsyncRead, AsyncReadExt as _, AsyncWrite, AsyncWriteExt as _};
use tokio::net::TcpStream;
use tokio_rustls::rustls::pki_types::ServerName;
use tokio_rustls::TlsConnector;
use tokio_tungstenite::tungstenite;
use url::Url;

use super::client::ClientError;
use crate::serverauth::Route;
use crate::serverconfig::EgressProxy;

/// Longest answer of a proxy that is read.
const MAX_HEAD_BYTES: usize = 16 * 1024;

pub(super) trait Stream: AsyncRead + AsyncWrite + Send + Unpin {}

impl<T: AsyncRead + AsyncWrite + Send + Unpin> Stream for T {}

fn failed(error: std::io::Error) -> ClientError {
    ClientError::Transport(Box::new(tungstenite::Error::Io(error)))
}

/// Connects to `host`, whatever it resolves to.
pub(super) async fn straight(host: &str, port: u16) -> Result<Box<dyn Stream>, ClientError> {
    let host = host.trim_start_matches('[').trim_end_matches(']');
    let stream = TcpStream::connect((host, port)).await.map_err(failed)?;
    Ok(Box::new(stream))
}

/// Connects the way that was checked, and no other.
pub(super) async fn along(route: &Route) -> Result<Box<dyn Stream>, ClientError> {
    let Some(proxy) = &route.way.proxy else {
        let port = route.url.port_or_known_default().unwrap_or_default();
        return Ok(Box::new(connect(&route.way.addresses, port).await?));
    };
    // Its error would quote the URL.
    let url = Url::parse(proxy.expose_url());
    let url = url.map_err(|_| ClientError::Proxy("its URL is unusable".to_owned()))?;
    let port = url.port_or_known_default().unwrap_or_default();
    let stream = connect(&route.way.addresses, port).await?;
    if url.scheme() == "https" {
        let stream = secured(stream, proxy).await?;
        return pass(stream, &url, &route.url).await;
    }
    pass(stream, &url, &route.url).await
}

async fn connect(addresses: &[IpAddr], port: u16) -> Result<TcpStream, ClientError> {
    let addresses: Vec<_> = addresses
        .iter()
        .map(|ip| SocketAddr::new(*ip, port))
        .collect();
    TcpStream::connect(addresses.as_slice())
        .await
        .map_err(failed)
}

async fn secured(stream: TcpStream, proxy: &EgressProxy) -> Result<impl Stream, ClientError> {
    let config =
        crate::client::wsconn::tls_config().map_err(|e| ClientError::Tls(e.to_string()))?;
    let name = ServerName::try_from(proxy.host().to_owned());
    let name = name.map_err(|_| ClientError::Proxy("its host is no name".to_owned()))?;
    let connecting = TlsConnector::from(config).connect(name, stream);
    connecting.await.map_err(failed)
}

/// Has the proxy pass everything on to the host of `target`.
async fn pass<S: Stream + 'static>(
    mut stream: S,
    proxy: &Url,
    target: &Url,
) -> Result<Box<dyn Stream>, ClientError> {
    let host = target.host_str().unwrap_or_default();
    let port = target.port_or_known_default().unwrap_or_default();
    let credentials = credentials(proxy)
        .map(|credentials| format!("Proxy-Authorization: Basic {credentials}\r\n"))
        .unwrap_or_default();
    let request =
        format!("CONNECT {host}:{port} HTTP/1.1\r\nHost: {host}:{port}\r\n{credentials}\r\n");
    stream.write_all(request.as_bytes()).await.map_err(failed)?;
    stream.flush().await.map_err(failed)?;
    // Byte by byte: what follows the head is the server's.
    let mut head = Vec::new();
    while !head.ends_with(b"\r\n\r\n") {
        if head.len() == MAX_HEAD_BYTES {
            return Err(ClientError::Proxy("its answer is too long".to_owned()));
        }
        head.push(stream.read_u8().await.map_err(failed)?);
    }
    let status = std::str::from_utf8(&head).ok().and_then(|head| {
        let rest = head.strip_prefix("HTTP/1.")?;
        let status = rest.split_ascii_whitespace().nth(1)?;
        status.parse::<u16>().ok()
    });
    match status {
        Some(200..=299) => Ok(Box::new(stream)),
        Some(status) => Err(ClientError::Proxy(format!("it answered {status}"))),
        None => Err(ClientError::Proxy("its answer is no HTTP".to_owned())),
    }
}

/// `user:password` of a URL in Base64, if it has either.
fn credentials(proxy: &Url) -> Option<String> {
    let password = proxy.password();
    if proxy.username().is_empty() && password.is_none() {
        return None;
    }
    let mut both: Vec<u8> = percent_decode_str(proxy.username()).collect();
    both.push(b':');
    both.extend(percent_decode_str(password.unwrap_or_default()));
    Some(base64::engine::general_purpose::STANDARD.encode(both))
}

#[cfg(test)]
mod tests {
    use tokio::net::TcpListener;

    use super::super::Client;
    use super::*;
    use crate::serverauth::Way;

    fn route(url: &str, addresses: &[&str], proxy: Option<&str>) -> Route {
        let addresses = addresses.iter().map(|ip| ip.parse().unwrap()).collect();
        let proxy = proxy.map(|proxy| EgressProxy::parse(proxy).unwrap());
        Route {
            url: Url::parse(url).unwrap(),
            way: Way { addresses, proxy },
        }
    }

    async fn listen() -> (TcpListener, u16) {
        let listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
        let port = listener.local_addr().unwrap().port();
        (listener, port)
    }

    async fn head(stream: &mut TcpStream) -> String {
        let mut head = Vec::new();
        while !head.ends_with(b"\r\n\r\n") {
            head.push(stream.read_u8().await.unwrap());
        }
        String::from_utf8(head).unwrap()
    }

    /// The name is one no resolver knows; the server is still told of it.
    #[tokio::test]
    async fn a_checked_address_is_dialed_instead_of_the_name() {
        let (listener, port) = listen().await;
        let host = format!("tunnel.invalid:{port}");
        let url = format!("ws://{host}/t");
        // The first refuses, as nothing listens there.
        let route = route(&url, &["::1", "127.0.0.1"], None);
        let client = Client::new(&url, "").unwrap().along(route);
        let accepted = async {
            let (stream, _) = listener.accept().await.unwrap();
            let mut heard = [0; 1024];
            stream.readable().await.unwrap();
            let count = stream.peek(&mut heard).await.unwrap();
            let request = String::from_utf8_lossy(&heard[..count]).into_owned();
            let socket = tokio_tungstenite::accept_async(stream).await.unwrap();
            (request, socket)
        };
        let (connected, (request, _socket)) = tokio::join!(client.connect(), accepted);
        connected.unwrap();
        assert!(client.connected());
        assert!(request.contains(&format!("Host: {host}\r\n")), "{request}");
    }

    #[tokio::test]
    async fn a_proxy_is_asked_for_the_host_of_the_url() {
        for (url, user, target, sent) in [
            ("ws://t.invalid/x", "", "t.invalid:80", None),
            ("wss://t.invalid/x", "u@", "t.invalid:443", Some("dTo=")),
            (
                "ws://[2001:db8::1]:8/",
                ":p%40@",
                "[2001:db8::1]:8",
                Some("OnBA"),
            ),
        ] {
            let (listener, port) = listen().await;
            let proxy = format!("http://{user}proxy.invalid:{port}");
            let route = route(url, &["127.0.0.1"], Some(&proxy));
            let answering = async {
                let (mut stream, _) = listener.accept().await.unwrap();
                let asked = head(&mut stream).await;
                stream
                    .write_all(b"HTTP/1.1 200 OK\r\nx: y\r\n\r\nhello")
                    .await
                    .unwrap();
                asked
            };
            let (passed, asked) = tokio::join!(along(&route), answering);
            let mut heard = [0; 5];
            passed.unwrap().read_exact(&mut heard).await.unwrap();
            assert_eq!(&heard, b"hello");
            let sent = sent.map(|sent| format!("Proxy-Authorization: Basic {sent}\r\n"));
            let sent = sent.unwrap_or_default();
            assert_eq!(
                asked,
                format!("CONNECT {target} HTTP/1.1\r\nHost: {target}\r\n{sent}\r\n")
            );
        }
    }

    /// Nor is there another way when the proxy cannot be reached.
    #[tokio::test]
    async fn a_proxy_that_refuses_is_the_end_of_it() {
        let long = format!("HTTP/1.1 200 {}", "x".repeat(MAX_HEAD_BYTES));
        for (answer, why) in [
            ("HTTP/1.1 407 Who?\r\n\r\n", "it answered 407"),
            ("SSH-2.0-x\r\n\r\n", "its answer is no HTTP"),
            (&long, "its answer is too long"),
        ] {
            let (listener, port) = listen().await;
            let proxy = format!("http://u:hunter2@proxy.invalid:{port}"); // pragma: allowlist secret
            let route = route("ws://t.invalid/", &["127.0.0.1"], Some(&proxy));
            let answering = async {
                let (mut stream, _) = listener.accept().await.unwrap();
                head(&mut stream).await;
                stream.write_all(answer.as_bytes()).await.unwrap();
                stream
            };
            let (refused, _stream) = tokio::join!(along(&route), answering);
            let Err(refused) = refused else {
                panic!("{answer:?} is no permission");
            };
            assert_eq!(refused.to_string(), format!("egress proxy: {why}"));
        }
        for (addresses, proxy) in [
            (&[][..], "http://proxy.invalid:1"),
            (&["127.0.0.1"], "http://proxy.invalid:1"),
        ] {
            let route = route("ws://localhost/", addresses, Some(proxy));
            assert!(along(&route).await.is_err());
        }
    }

    /// What is said to a proxy that has a certificate is not for others.
    #[tokio::test]
    async fn a_secure_proxy_is_asked_over_tls() {
        let (listener, port) = listen().await;
        let proxy = format!("https://u:hunter2@proxy.invalid:{port}"); // pragma: allowlist secret
        let route = route("ws://t.invalid/", &["127.0.0.1"], Some(&proxy));
        let answering = async {
            let (mut stream, _) = listener.accept().await.unwrap();
            stream.read_u8().await.unwrap()
        };
        let (refused, first) = tokio::join!(along(&route), answering);
        assert!(refused.is_err());
        assert_eq!(first, 0x16, "no TLS handshake");
    }
}
