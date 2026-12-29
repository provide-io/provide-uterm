// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! The reference's corpus of what `ushell` asks of the web, and where.

use std::io;
use std::net::{IpAddr, Ipv4Addr};
use std::sync::Mutex;

use serde_json::{json, Value};
use tokio::io::{AsyncBufReadExt as _, AsyncReadExt as _, AsyncWriteExt as _, BufReader};
use tokio::net::{TcpListener, TcpStream};

use super::*;
use crate::serverauth::Way;
use crate::serverconfig::{ConfigValue, EgressProxy};
use crate::shell::{ConnectorConfig, UshellConnector, PROMPT};

const CORPUS: &str = include_str!(concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../provide-uterm-ts/testdata/ushellegress_golden.json"
));

/// The names of the corpus, and no others.
struct Listed(Value);

#[async_trait]
impl Resolver for Listed {
    async fn resolve(&self, host: &str) -> io::Result<Vec<IpAddr>> {
        let found = self.0[host].as_array();
        let found = found.ok_or_else(|| io::Error::other("no such host"))?;
        let found = found.iter().map(|ip| ip.as_str().unwrap().parse().unwrap());
        Ok(found.collect())
    }
}

/// Notes where a request goes, and sends it to a proxy on this machine, which
/// is told the whole URL, in place of the addresses of the corpus.
struct Diverted {
    /// `None` where the shell would go by itself.
    internet: Option<Internet>,
    dialled: Mutex<Vec<Value>>,
    here: EgressProxy,
}

#[async_trait]
impl Guard for Diverted {
    async fn client_for(&self, url: &Url) -> Result<Client, String> {
        if let Some(internet) = &self.internet {
            let route = internet.route(url).await?;
            assert_eq!(route.url, *url);
            let end = if route.way.proxy.is_some() {
                "proxy"
            } else {
                "address"
            };
            let dialled = json!({end: route.way.addresses[0], "url": url.as_str()});
            self.dialled.lock().unwrap().push(dialled);
        }
        let way = Way {
            addresses: vec![Ipv4Addr::LOCALHOST.into()],
            proxy: Some(self.here.clone()),
        };
        client_along(MEDIA_TIMEOUT, &way).map_err(|error| error.to_string())
    }
}

/// Answers one request of a proxy's client from the pages.
async fn answer(stream: TcpStream, pages: &Value) {
    let mut stream = BufReader::new(stream);
    let (mut head, mut length) = (Vec::new(), 0);
    loop {
        let mut line = String::new();
        stream.read_line(&mut line).await.unwrap();
        if line.trim().is_empty() {
            break;
        }
        if let Some(size) = line.to_lowercase().strip_prefix("content-length:") {
            length = size.trim().parse().unwrap();
        }
        head.push(line);
    }
    let mut body = vec![0; length];
    stream.read_exact(&mut body).await.unwrap();
    let url = head[0].split(' ').nth(1).unwrap();
    let missing = json!({"status": 404, "body": "nothing here", "location": null});
    let page = pages.get(url).unwrap_or(&missing);
    let location = page["location"]
        .as_str()
        .map_or_else(String::new, |to| format!("Location: {to}\r\n"));
    let body = page["body"].as_str().unwrap();
    let answer = format!(
        "HTTP/1.1 {} X\r\n{location}Content-Length: {}\r\nConnection: close\r\n\r\n{body}",
        page["status"],
        body.len()
    );
    stream.write_all(answer.as_bytes()).await.unwrap();
}

/// What the shell writes to `line`, without the echo.
async fn typed(web: Web, line: &str) -> String {
    let config = ConnectorConfig {
        web,
        ..ConnectorConfig::default()
    };
    let shell = UshellConnector::new("s1", config);
    shell.start();
    // The greeting, which would come before what an animation shows.
    shell.poll_messages().await;
    let mut frames = shell.handle_input(&format!("{line}\r")).await;
    frames.remove(0);
    let data = |frame: &Value| frame["data"].as_str().unwrap().to_owned();
    let mut output = String::new();
    loop {
        for frame in frames.into_iter().map(Value::Object) {
            if frame["type"] == "term" {
                output.push_str(&data(&frame));
            }
        }
        if output.ends_with(PROMPT) {
            return output;
        }
        frames = shell.poll_messages().await;
    }
}

#[tokio::test]
async fn requests_go_where_the_setting_lets_them() {
    let corpus: Value = serde_json::from_str(CORPUS).unwrap();
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
    let here = format!("http://{}", listener.local_addr().unwrap());
    let here = EgressProxy::parse(&here).unwrap();
    let pages = corpus["pages"].clone();
    tokio::spawn(async move {
        loop {
            let (stream, _) = listener.accept().await.unwrap();
            answer(stream, &pages).await;
        }
    });
    let rows = corpus["rows"].as_array().unwrap();
    assert_eq!(rows.len(), 43);
    for row in rows {
        let mut settings = json!({"egress_proxy_url": row["proxy"]});
        if !row["block"].is_null() {
            settings["ushell_block_private_addresses"] = row["block"].clone();
        }
        let security = SecurityConfig::from_value(&ConfigValue::from(&settings)).unwrap();
        let internet = Internet::new(&security, Arc::new(Listed(corpus["hosts"].clone())));
        let is_guarded = internet.is_some();
        assert_eq!(ushell_web(&security).is_guarded(), is_guarded);
        let diverted = Arc::new(Diverted {
            internet,
            dialled: Mutex::default(),
            here: here.clone(),
        });
        let web = Web::guarded(Arc::<Diverted>::clone(&diverted));
        let output = typed(web, row["line"].as_str().unwrap()).await;
        let dialled = diverted.dialled.lock().unwrap().clone();
        let mut got = row.clone();
        got["output"] = json!(output);
        got["dialled"] = if is_guarded {
            json!(dialled)
        } else {
            Value::Null
        };
        assert_eq!(got, *row);
    }
}

/// What the settings give refuses without asking anybody.
#[tokio::test]
async fn the_guard_of_the_settings_is_the_one_that_is_asked() {
    let mut security = SecurityConfig::default();
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
    let address = listener.local_addr().unwrap();
    security.ushell_block_private_addresses = true;
    let web = ushell_web(&security);
    assert_eq!(format!("{web:?}"), "Web { guarded: true }");
    let output = typed(web, &format!("fetch http://{address}/")).await;
    assert!(output.contains(REFUSED), "{output}");
    let error = Internet::new(&security, Arc::new(SystemResolver)).unwrap();
    let url = Url::parse(&format!("http://{address}/")).unwrap();
    assert_eq!(error.client_for(&url).await.unwrap_err(), REFUSED);
}
