// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! The identity provider of `dev_token` mode: it signs itself one token at
//! startup, and the ordinary JWT check does the rest. There is no way around
//! authentication, only a token in a file its owner can read.

use std::fs::{self, OpenOptions};
use std::io::{self, Read as _, Write as _};
use std::path::{Path, PathBuf};

use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use base64::Engine as _;
use hmac::{Hmac, KeyInit, Mac};
use serde_json::{json, Map, Value};
use sha2::Sha256;

use super::{info, random_token};
use crate::hub::{new_real_clock, SharedClock};
use crate::pycompat::{dumps_map, strip, DumpsOptions};
use crate::serverconfig::{AuthConfig, Secret};

/// Names the file the token is written to, instead of
/// `~/.cache/uterm/dev_token`.
pub const DEV_TOKEN_PATH_ENV: &str = "UTERM_DEV_TOKEN_PATH";

/// How long the token is good for, in seconds.
pub const DEV_TOKEN_TTL_S: u64 = 24 * 3600;

const DEFAULT_PATH: [&str; 3] = [".cache", "uterm", "dev_token"];
const DEFAULT_ISSUER: &str = "provide-uterm-dev";
const DEFAULT_AUDIENCE: &str = "provide-uterm-server";

/// How many random bytes the signing secret and the worker token hold.
const SECRET_BYTES: usize = 48;
const WORKER_TOKEN_BYTES: usize = 32;

/// The largest token file read, in bytes.
const MAX_FILE_BYTES: u64 = 64 * 1024;

/// Why the development token could not be set up.
#[derive(Debug, thiserror::Error)]
pub enum DevIdpError {
    /// The system gave no randomness.
    #[error("cannot generate the dev token secret: {0}")]
    Random(#[from] getrandom::Error),
    /// There is no home directory and no path was given.
    #[error("no home directory for the dev token; set {DEV_TOKEN_PATH_ENV}")]
    NoHome,
    /// The token file could not be written.
    #[error("cannot write the dev token to {}: {source}", path.display())]
    Write {
        /// The file.
        path: PathBuf,
        /// What went wrong.
        source: io::Error,
    },
}

/// What the development token says.
#[derive(Clone)]
pub struct DevIdpOptions {
    /// The file to write; `None` for the usual one.
    pub token_path: Option<PathBuf>,
    /// The subject.
    pub subject: String,
    /// The role names.
    pub roles: Vec<String>,
    /// The tenant, if any.
    pub tenant: Option<String>,
    /// The lifetime in seconds.
    pub ttl_s: u64,
    /// The clock the token is dated by.
    pub clock: SharedClock,
}

impl Default for DevIdpOptions {
    /// An admin called `dev-user`, for a day.
    fn default() -> Self {
        Self {
            token_path: None,
            subject: "dev-user".to_owned(),
            roles: vec!["admin".to_owned()],
            tenant: None,
            ttl_s: DEV_TOKEN_TTL_S,
            clock: new_real_clock(),
        }
    }
}

impl std::fmt::Debug for DevIdpOptions {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("DevIdpOptions")
            .field("token_path", &self.token_path)
            .field("subject", &self.subject)
            .field("roles", &self.roles)
            .field("tenant", &self.tenant)
            .field("ttl_s", &self.ttl_s)
            .finish_non_exhaustive()
    }
}

/// The token file: `explicit`, else [`DEV_TOKEN_PATH_ENV`], else the one in
/// the home directory. `None` without a home directory.
#[must_use]
pub fn dev_token_path(explicit: Option<&Path>) -> Option<PathBuf> {
    let from_env = std::env::var_os(DEV_TOKEN_PATH_ENV).map(PathBuf::from);
    token_path_from(explicit, from_env, std::env::home_dir())
}

pub(super) fn token_path_from(
    explicit: Option<&Path>,
    from_env: Option<PathBuf>,
    home: Option<PathBuf>,
) -> Option<PathBuf> {
    let set = |path: &PathBuf| !path.as_os_str().is_empty();
    explicit
        .map(Path::to_path_buf)
        .or_else(|| from_env.filter(set))
        .or_else(|| {
            home.filter(set)
                .map(|home| home.join(PathBuf::from_iter(DEFAULT_PATH)))
        })
}

/// Turns `dev_token` settings into `jwt` ones with a fresh secret, writes a
/// token for them to a file only its owner can read, and returns it.
///
/// # Errors
///
/// There is no randomness or no place for the file. The settings are then
/// unchanged.
pub fn setup_dev_idp(
    auth: &mut AuthConfig,
    options: &DevIdpOptions,
) -> Result<Secret, DevIdpError> {
    let secret = Secret::new(random_token(SECRET_BYTES)?);
    let worker_token = match &auth.worker_bearer_token {
        Some(token) if !token.expose().is_empty() => token.clone(),
        _ => Secret::new(random_token(WORKER_TOKEN_BYTES)?),
    };
    let or_default =
        |value: &str, default: &str| if value.is_empty() { default } else { value }.to_owned();
    let issuer = or_default(&auth.jwt_issuer, DEFAULT_ISSUER);
    let audience = or_default(&auth.jwt_audience, DEFAULT_AUDIENCE);
    // Wall time is far inside the exact range of a float.
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    let now = options.clock.wall().max(0.0) as u64;
    let mut claims = Map::from_iter([
        ("sub".to_owned(), json!(options.subject)),
        ("iss".to_owned(), json!(issuer)),
        ("aud".to_owned(), json!(audience)),
        ("iat".to_owned(), json!(now)),
        ("exp".to_owned(), json!(now.saturating_add(options.ttl_s))),
    ]);
    claims.insert(auth.jwt_roles_claim.clone(), json!(options.roles));
    if let Some(tenant) = options.tenant.as_ref().filter(|t| !strip(t).is_empty()) {
        claims.insert(auth.jwt_tenant_claim.clone(), json!(tenant));
    }
    let token = Secret::new(sign_hs256(&claims, secret.expose()));

    let path = dev_token_path(options.token_path.as_deref()).ok_or(DevIdpError::NoHome)?;
    write_token(&path, token.expose()).map_err(|source| DevIdpError::Write {
        path: path.clone(),
        source,
    })?;

    "jwt".clone_into(&mut auth.mode);
    auth.jwt_public_key_pem = Some(secret);
    auth.jwt_algorithms = vec!["HS256".to_owned()];
    auth.jwt_issuer = issuer;
    auth.jwt_audience = audience;
    auth.worker_bearer_token = Some(worker_token);
    let source = if options.token_path.is_some() {
        "token_path"
    } else if std::env::var_os(DEV_TOKEN_PATH_ENV).is_some_and(|value| !value.is_empty()) {
        DEV_TOKEN_PATH_ENV
    } else {
        "~/.cache/uterm/dev_token"
    };
    info(&format!(
        "dev_idp_token_issued source={source} ttl_s={}",
        options.ttl_s
    ));
    Ok(token)
}

/// A compact HS256 token, byte for byte as `PyJWT` writes it.
pub(crate) fn sign_hs256(claims: &Map<String, Value>, secret: &str) -> String {
    let encode = |text: &str| URL_SAFE_NO_PAD.encode(text);
    let header = encode(r#"{"alg":"HS256","typ":"JWT"}"#);
    let input = format!(
        "{header}.{}",
        encode(&dumps_map(claims, &DumpsOptions::COMPACT))
    );
    // HMAC takes a key of any length, so the error arm is never taken; an
    // empty signature is refused everywhere.
    let signature = Hmac::<Sha256>::new_from_slice(secret.as_bytes()).map_or_else(
        |_| String::new(),
        |mut mac| {
            mac.update(input.as_bytes());
            URL_SAFE_NO_PAD.encode(mac.finalize().into_bytes())
        },
    );
    format!("{input}.{signature}")
}

/// Puts the token in place in one step, so that the file is never there with
/// other permissions or half a token.
fn write_token(path: &Path, token: &str) -> io::Result<()> {
    let name = path
        .file_name()
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "not a file path"))?;
    if let Some(parent) = path.parent().filter(|p| !p.as_os_str().is_empty()) {
        let mut builder = fs::DirBuilder::new();
        builder.recursive(true);
        #[cfg(unix)]
        std::os::unix::fs::DirBuilderExt::mode(&mut builder, 0o700);
        builder.create(parent)?;
    }
    let mut temporary = name.to_owned();
    temporary.push(format!(
        ".{}.tmp",
        random_token(8).map_err(io::Error::other)?
    ));
    let temporary = path.with_file_name(temporary);
    let mut options = OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    let written = options.open(&temporary).and_then(|mut file| {
        file.write_all(token.as_bytes())?;
        file.sync_all()?;
        fs::rename(&temporary, path)
    });
    if written.is_err() {
        // Best effort: the first error is the one to report.
        let _ = fs::remove_file(&temporary);
    }
    written
}

/// The token a server on this machine last issued, if there is one.
#[must_use]
pub fn read_dev_token(token_path: Option<&Path>) -> Option<Secret> {
    let path = dev_token_path(token_path)?;
    if !fs::metadata(&path).ok()?.is_file() {
        return None;
    }
    let mut text = String::new();
    let file = fs::File::open(path).ok()?;
    file.take(MAX_FILE_BYTES).read_to_string(&mut text).ok()?;
    let token = strip(&text);
    (!token.is_empty()).then(|| Secret::new(token))
}
