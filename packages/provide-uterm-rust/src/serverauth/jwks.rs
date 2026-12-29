// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! The signing keys an issuer publishes.

use std::fmt;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use axum::http::HeaderMap;
use serde_json::{Map, Value};

use super::jwt::{JwtError, JwtVerifier};
use super::object;
use super::outbound::{HttpClient, WebhookError};
use super::route::Egress;
use crate::hub::SharedClock;
use crate::pycompat::loads_strict;

/// The longest a fetch may take, in all.
pub(super) const FETCH_TIMEOUT: Duration = Duration::from_secs(10);

/// How long a fetched key set is used, in seconds.
pub(super) const LIFESPAN_S: f64 = 300.0;

/// How long after a fetch an unknown key id does not cause another. Anyone
/// can make up a key id.
pub(super) const COOLDOWN_S: f64 = 30.0;

/// How long after a failed fetch the failure stands, in seconds.
pub(super) const FAILURE_BACKOFF_S: f64 = 5.0;

/// The most keys kept from one set.
const MAX_KEYS: usize = 256;

type Keys = Vec<(String, JwtVerifier)>;

#[derive(Default)]
struct Cache {
    keys: Keys,
    fetched_at: Option<f64>,
    failed_at: Option<f64>,
}

/// The key set at one URL, fetched when needed and kept for a while.
pub(super) struct JwksClient(Arc<Shared>);

struct Shared {
    url: String,
    http: HttpClient,
    clock: SharedClock,
    cache: Mutex<Cache>,
    fetching: tokio::sync::Mutex<()>,
}

impl fmt::Debug for JwksClient {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("JwksClient").finish_non_exhaustive()
    }
}

impl JwksClient {
    pub(super) fn new(url: String, egress: Egress, clock: SharedClock) -> Self {
        Self(Arc::new(Shared {
            url,
            http: HttpClient::new(FETCH_TIMEOUT, egress),
            clock,
            cache: Mutex::new(Cache::default()),
            fetching: tokio::sync::Mutex::new(()),
        }))
    }

    /// The key called `kid`.
    pub(super) async fn key(&self, kid: Option<&str>) -> Result<JwtVerifier, JwtError> {
        let kid = kid.filter(|kid| !kid.is_empty()).ok_or_else(unknown)?;
        if let Some(found) = self.0.cached(kid)? {
            return Ok(found);
        }
        // A task of its own, as the fetch is for everybody: whoever asked for it
        // may leave, and what came of it is still remembered.
        let (shared, kid) = (Arc::clone(&self.0), kid.to_owned());
        let fetching = tokio::spawn(async move { shared.fetched(&kid).await });
        let interrupted = |_| Err(JwtError::Jwks("The fetch was interrupted".to_owned()));
        fetching.await.unwrap_or_else(interrupted)
    }
}

fn unknown() -> JwtError {
    JwtError::Jwks("Unable to find a signing key that matches the token".to_owned())
}

impl Shared {
    fn cache(&self) -> MutexGuard<'_, Cache> {
        self.cache.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// The key called `kid`, once the set was fetched if that is still due.
    async fn fetched(&self, kid: &str) -> Result<JwtVerifier, JwtError> {
        let _one_at_a_time = self.fetching.lock().await;
        // Another request may have fetched while this one waited.
        if let Some(found) = self.cached(kid)? {
            return Ok(found);
        }
        let fetched = self.fetch().await;
        let now = self.clock.monotonic();
        let mut cache = self.cache();
        match fetched {
            Ok(keys) => {
                *cache = Cache {
                    keys,
                    fetched_at: Some(now),
                    failed_at: None,
                };
                find(&cache.keys, kid).ok_or_else(unknown)
            }
            Err(error) => {
                cache.failed_at = Some(now);
                Err(error)
            }
        }
    }

    /// The key if it is cached, `None` if a fetch is due, and an error if one
    /// was made too recently.
    fn cached(&self, kid: &str) -> Result<Option<JwtVerifier>, JwtError> {
        let now = self.clock.monotonic();
        let cache = self.cache();
        let within = |at: Option<f64>, limit: f64| at.is_some_and(|at| now - at < limit);
        if within(cache.fetched_at, LIFESPAN_S) {
            if let Some(found) = find(&cache.keys, kid) {
                return Ok(Some(found));
            }
        }
        if within(cache.fetched_at, COOLDOWN_S) {
            return Err(unknown());
        }
        if within(cache.failed_at, FAILURE_BACKOFF_S) {
            return Err(JwtError::Jwks(
                "The signing keys could not be fetched a moment ago".to_owned(),
            ));
        }
        Ok(None)
    }

    async fn fetch(&self) -> Result<Keys, JwtError> {
        let failed = |error: &dyn fmt::Display| {
            JwtError::Jwks(format!("Fail to fetch data from the url, err: \"{error}\""))
        };
        let answer = self.http.get(&self.url, HeaderMap::new()).await;
        let answer = answer.map_err(|e| failed(&e))?;
        if answer.status != 200 {
            return Err(failed(&WebhookError::Status(answer.status)));
        }
        let set = loads_strict(&answer.body)
            .map_err(|e| failed(&e))
            .map(object)?
            .ok_or_else(|| {
                JwtError::Jwks("The JWKS endpoint did not return a JSON object".to_owned())
            })?;
        let keys = signing_keys(set);
        if keys.is_empty() {
            return Err(JwtError::Jwks(
                "The JWKS endpoint did not contain any signing keys".to_owned(),
            ));
        }
        Ok(keys)
    }
}

fn find(keys: &Keys, kid: &str) -> Option<JwtVerifier> {
    let mut keys = keys.iter();
    keys.find(|(id, _)| id == kid).map(|(_, key)| key.clone())
}

/// The named keys of a set that are for signing and of a kind supported here.
/// The others are passed over, as they may serve other clients.
pub(super) fn signing_keys(mut set: Map<String, Value>) -> Keys {
    let Some(Value::Array(keys)) = set.remove("keys") else {
        return Vec::new();
    };
    let read = |key: Value| {
        let key = object(key)?;
        let for_signing = matches!(key.get("use").map(Value::as_str), None | Some(Some("sig")));
        let kid = key.get("kid")?.as_str().filter(|kid| !kid.is_empty())?;
        let verifier = JwtVerifier::from_jwk(&key).filter(|_| for_signing)?;
        Some((kid.to_owned(), verifier))
    };
    keys.into_iter().filter_map(read).take(MAX_KEYS).collect()
}
