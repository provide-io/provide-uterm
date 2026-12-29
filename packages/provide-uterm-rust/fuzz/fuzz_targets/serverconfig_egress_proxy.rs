// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! `security.egress_proxy_url`. What is accepted names the same proxy to the
//! HTTP client, which is never a metadata service, and no credentials are told.

#![no_main]

use libfuzzer_sys::fuzz_target;
use provide_uterm::serverconfig::EgressProxy;
use url::{Host, Url};

const PASSWORD: &str = "hunter2-and-more"; // pragma: allowlist secret

fuzz_target!(|text: &str| {
    // On its own, and after credentials: a text with no `@` spoils the URL.
    let whole = format!("http://ops:{PASSWORD}{text}");
    for url in [text, &whole] {
        let proxy = match EgressProxy::parse(url) {
            Ok(proxy) => proxy,
            Err(error) => {
                assert!(!error.to_string().contains(PASSWORD));
                continue;
            }
        };
        let shown = proxy.to_string();
        assert!(!shown.contains(PASSWORD));
        assert!(!shown.contains('@') || shown.contains("://***@"));
        assert_eq!(format!("{proxy:?}"), format!("<{shown}>"));
        // The client may refuse what is accepted here, but not misread it.
        let Ok(client) = Url::parse(url) else {
            continue;
        };
        let told = Url::parse(&shown).expect("without the credentials it is still a URL");
        assert_eq!(client.host(), told.host());
        assert_eq!(client.port(), told.port());
        assert_eq!(client.path(), "/");
        assert!(client.query().is_none() && client.fragment().is_none());
        if let Some(Host::Ipv4(address)) = client.host() {
            assert_ne!(address.octets(), [169, 254, 169, 254]);
        }
    }
});
