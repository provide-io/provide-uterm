// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! `security.egress_proxy_url`: what it may say, and how it is shown.

use std::fmt;
use std::net::Ipv6Addr;

use super::error::ErrorDetail;
use super::field::{Field, Read, Secret};
use super::session::ConnectorTypes;
use super::value::ConfigValue;
use crate::serverauth::{addresses_in_host, is_metadata_address};

/// The HTTP proxy that webhooks leave through.
///
/// Its URL may hold credentials, so `Debug` and the configuration as a document
/// show `***` in their place.
#[derive(Clone, PartialEq, Eq)]
pub struct EgressProxy {
    url: Secret,
    host: String,
}

impl EgressProxy {
    /// Reads `scheme://[user[:password]@]host:port`.
    ///
    /// The address is the operator's choice, so it may be private or loopback;
    /// a metadata service is never one.
    ///
    /// # Errors
    ///
    /// The reference's messages. None quotes any part of the value: what is
    /// wrong with it may be that its password is in the wrong place.
    pub fn parse(text: &str) -> Result<Self, ErrorDetail> {
        Self::read_url(text)
            .map_err(|why| ErrorDetail::value(format!("security.egress_proxy_url {why}")))
    }

    /// The same for a setting of another name, which the reason leaves out.
    pub(crate) fn read_url(text: &str) -> Result<Self, &'static str> {
        let is_unusable = |c: char| c <= ' ' || c == '\x7f' || c == '\\';
        if text.contains(is_unusable) {
            return Err("must not contain spaces, control characters or backslashes");
        }
        let (scheme, rest) = text.split_once(':').unwrap_or(("", text));
        let (authority, path) = match rest.strip_prefix("//") {
            Some(rest) => rest.split_at(rest.find(['/', '?', '#']).unwrap_or(rest.len())),
            None => ("", rest),
        };
        let (user, address) = authority.rsplit_once('@').unwrap_or(("", authority));
        let Some((host, port)) = host_and_port(address) else {
            return Err("must be http(s)://host:port with a valid port");
        };
        if !["http", "https"].contains(&scheme.to_ascii_lowercase().as_str()) {
            return Err("must use http or https");
        }
        if host.is_empty() || user.contains('@') {
            return Err("must include a host");
        }
        if port == 0 {
            return Err("must include a port between 1 and 65535");
        }
        if !["", "/"].contains(&path) {
            return Err("must not have a path, a query or a fragment");
        }
        let mut addresses = addresses_in_host(host)
            .ok_or("host is not allowed")?
            .into_iter();
        if addresses.any(is_metadata_address) {
            return Err("host is not allowed");
        }
        Ok(Self {
            url: Secret::new(text),
            host: host.to_ascii_lowercase(),
        })
    }

    /// The URL with its credentials. Never log it.
    pub(crate) fn expose_url(&self) -> &str {
        self.url.expose()
    }

    /// The host in lower case, without the brackets of an IPv6 address.
    pub(crate) fn host(&self) -> &str {
        &self.host
    }
}

/// The host, and the port or zero; `None` if they cannot be told apart.
fn host_and_port(address: &str) -> Option<(&str, u16)> {
    let (host, rest) = match address.strip_prefix('[') {
        Some(address) => {
            let (host, rest) = address.split_once(']')?;
            host.parse::<Ipv6Addr>().ok()?;
            (host, rest)
        }
        None => address.split_at(address.find(':').unwrap_or(address.len())),
    };
    let port = match rest {
        "" | ":" => 0,
        rest => {
            let digits = rest.strip_prefix(':')?;
            let is_number = digits.bytes().all(|byte| byte.is_ascii_digit());
            is_number.then(|| digits.parse().ok()).flatten()?
        }
    };
    Some((host, port))
}

/// The URL without the credentials.
impl fmt::Display for EgressProxy {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let url = self.url.expose();
        let shown = url
            .split_once("://")
            .zip(url.rsplit_once('@'))
            .map(|((scheme, _), (_, address))| format!("{scheme}://***@{address}"));
        f.write_str(shown.as_deref().unwrap_or(url))
    }
}

impl fmt::Debug for EgressProxy {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "<{self}>")
    }
}

impl Field for EgressProxy {
    fn read(value: &ConfigValue, known: &ConnectorTypes) -> Read<Self> {
        let text = String::read(value, known)?;
        Self::parse(&text).map_err(|error| vec![error])
    }

    fn dump(&self) -> ConfigValue {
        ConfigValue::Str(self.to_string())
    }
}

#[cfg(test)]
mod tests {
    use std::net::IpAddr;

    use proptest::prelude::*;

    use super::EgressProxy;

    #[test]
    fn the_credentials_are_not_shown() {
        for (url, shown) in [
            (
                "http://ops:hunter2@Proxy.example:1", // pragma: allowlist secret
                "http://***@Proxy.example:1",
            ),
            ("https://hunter2@[::1]:3128/", "https://***@[::1]:3128/"),
            ("http://@proxy.example:1", "http://***@proxy.example:1"),
            ("HTTP://10.0.0.5.:1", "HTTP://10.0.0.5.:1"),
        ] {
            let proxy = EgressProxy::parse(url).unwrap();
            assert_eq!(proxy.to_string(), shown);
            assert_eq!(format!("{proxy:?}"), format!("<{shown}>"));
            assert_eq!(proxy.expose_url(), url);
        }
    }

    #[test]
    fn what_cannot_be_told_apart_is_refused() {
        for (url, why) in [
            ("http://[::1:3128", "a valid port"),
            ("http://[::1]3128", "a valid port"),
            ("http://[10.0.0.5]:1", "a valid port"),
            ("http://[proxy]:1", "a valid port"),
            ("http://proxy:+1", "a valid port"),
            ("http://proxy:1:2", "a valid port"),
            ("http://proxy:", "between 1 and 65535"),
            ("http:proxy:1", "include a host"),
            ("http:/proxy:1", "include a host"),
            ("http://a@b@:1", "include a host"),
            ("http://a:1@b:2@proxy:1", "include a host"),
            ("//proxy:1", "http or https"),
            ("http://pr\u{f6}xy:1", "host is not allowed"),
            ("http://127.1:1", "host is not allowed"),
            ("http://proxy:1 ", "spaces"),
            ("http://a\x7f@proxy:1", "spaces"),
        ] {
            let error = EgressProxy::parse(url).unwrap_err().to_string();
            assert!(error.contains(why), "{url:?}: {error}");
        }
    }

    proptest! {
        /// What is accepted has the host here that it has for the client.
        #[test]
        fn the_client_reads_the_same_host(
            url in "(?i)https?:/{0,3}([a-z0-9:@%.?#/_-]{0,8}@)?(\\[?[a-z0-9:.%]{1,12}\\]?)(:[0-9]{0,6})?[/?#]?",
        ) {
            let Ok(proxy) = EgressProxy::parse(&url) else { return Ok(()) };
            prop_assert!(!proxy.to_string().contains('@') || proxy.to_string().contains("//***@"));
            if let Ok(parsed) = url::Url::parse(&url) {
                let host = parsed.host_str().unwrap().trim_matches(['[', ']']);
                let same = match (host.parse::<IpAddr>(), proxy.host().trim_end_matches('.').parse::<IpAddr>()) {
                    (Ok(theirs), Ok(ours)) => ours == theirs,
                    _ => host == proxy.host(),
                };
                prop_assert!(same, "{url}: {host} is not {}", proxy.host());
            }
        }

        #[test]
        fn a_refusal_quotes_nothing(url in "\\PC{0,30}") {
            if let Err(error) = EgressProxy::parse(&url) {
                let error = error.to_string();
                prop_assert!(url.len() < 9 || !error.contains(&url), "{error}");
            }
        }
    }
}
