// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! The pass an SSH gateway makes for one request, and what a server believes of
//! it (Python `server/gateway_pass.py`).
//!
//! A pass is a JWT that opens one door once: it says which gateway asks, which
//! SSH key a person has proved to it, and from where. It never says who the
//! person is or what they may do. The design is `docs/decisions/ard-ssh-gateway-login.md`;
//! the corpus `gatewaypass` holds every port to the answers given here.

use std::collections::HashMap;
use std::sync::{LazyLock, Mutex, PoisonError};

use regex::Regex;

mod keys;
mod origin;
mod text;
mod used;

#[cfg(test)]
mod tests;

pub use keys::{GatewayKey, GatewayKeyError, GatewaySigner, PassToMake};
pub use origin::{is_safe_origin, pass_audience, AudienceError};
pub use text::{is_fingerprint, is_gateway_id};
pub use used::{UsedPasses, MAX_USED_PASSES};

/// The scheme of the `Authorization` header that carries a pass.
pub const PASS_SCHEME: &str = "UtermGateway";
/// Where a person registers a key. A gateway names it to whoever it refuses,
/// and it does not know where the server has its other pages.
pub const KEYS_PAGE: &str = "/app/ssh-keys";
/// An application close code: the key that opened this socket opens it no more.
/// 4403 echoes HTTP 403, and tells a gateway not to connect again.
pub const KEY_ENDED_CLOSE_CODE: u16 = 4403;
/// What a gateway gives the passes it makes.
pub const PASS_LIFETIME_S: u64 = 30;
/// The longest time a pass may be good for.
pub const MAX_PASS_LIFETIME_S: u64 = 60;
/// The most any clock may be off by.
pub const MAX_PASS_SKEW_S: u64 = 15;
/// The most a gateway's clock may be ahead, in seconds. For as long after its
/// start a server takes no pass, so this one is short.
pub const MAX_PASS_AHEAD_S: u64 = 3;
/// The longest token that is read at all, in characters.
pub const MAX_PASS_CHARS: usize = 4096;

// At the start of a header, or of another one that a proxy has joined to it.
static SCHEME: LazyLock<Option<Regex>> =
    LazyLock::new(|| Regex::new(&format!(r"(?i)(?:\A|,)[ \t]*{PASS_SCHEME}(?:[ \t,]|\z)")).ok());

/// The doors of a server, each of which a pass for it opens.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Door {
    /// Whether a key is known.
    Key,
    /// The list of sessions.
    Sessions,
    /// The terminal of one session.
    Open,
}

impl Door {
    /// The `act` that opens it.
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Key => "key",
            Self::Sessions => "sessions",
            Self::Open => "open",
        }
    }

    fn from_act(act: &str) -> Option<Self> {
        [Self::Key, Self::Sessions, Self::Open]
            .into_iter()
            .find(|door| door.as_str() == act)
    }
}

/// What a pass says.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GatewayPass {
    /// The gateway that made it.
    pub gateway: String,
    /// The origin of the server it is for.
    pub audience: String,
    /// When it was made, in seconds.
    pub issued_at: u64,
    /// When it is over.
    pub expires_at: u64,
    /// What it is told apart from others by.
    pub pass_id: String,
    /// The one door it opens.
    pub act: Door,
    /// The key somebody has proved to hold.
    pub fingerprint: String,
    /// Where they came from, for the audit trail only.
    pub address: String,
    /// The session, at the door [`Door::Open`] only.
    pub session_id: Option<String>,
}

/// Why a pass opens nothing. The words are for the log and the audit trail and
/// never for whoever sent the pass.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum PassRefusal {
    /// Not exactly one header, or another kind of login beside it.
    Credentials,
    /// It cannot be read.
    Malformed,
    /// Another algorithm or type.
    Header,
    /// A claim is missing, too many or of another form.
    Claims,
    /// A gateway that nobody configured.
    Gateway,
    /// Somebody else made it.
    Signature,
    /// It is for another server.
    Audience,
    /// Good for too long, or not at all.
    Lifetime,
    /// Made in the future.
    NotYet,
    /// Over.
    Expired,
    /// It may have been used before the server started. The next one is good.
    BeforeStart,
    /// It opens another door.
    Door,
    /// It is for another session.
    Session,
    /// Its gateway has asked too often in this second.
    Rate,
    /// It was used already.
    Used,
    /// There is no room to remember it.
    Full,
}

impl PassRefusal {
    /// The word of the corpus.
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Credentials => "credentials",
            Self::Malformed => "malformed",
            Self::Header => "header",
            Self::Claims => "claims",
            Self::Gateway => "gateway",
            Self::Signature => "signature",
            Self::Audience => "audience",
            Self::Lifetime => "lifetime",
            Self::NotYet => "not_yet",
            Self::Expired => "expired",
            Self::BeforeStart => "before_start",
            Self::Door => "door",
            Self::Session => "session",
            Self::Rate => "rate",
            Self::Used => "used",
            Self::Full => "full",
        }
    }
}

/// A pass that opens nothing.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("the pass is refused: {}", reason.as_str())]
pub struct PassRefused {
    /// Why.
    pub reason: PassRefusal,
    /// What it says, once its signature has proved who made it. Before that
    /// nothing in it is evidence.
    pub said: Option<Box<GatewayPass>>,
}

impl From<PassRefusal> for PassRefused {
    fn from(reason: PassRefusal) -> Self {
        Self { reason, said: None }
    }
}

/// One request with a pass.
#[derive(Debug, Clone, Copy)]
pub struct PassRequest<'a> {
    /// Its `Authorization` headers.
    pub authorization: &'a [String],
    /// Whether it carries a cookie or an API key as well.
    pub other_credentials: bool,
    /// The door it knocks at.
    pub door: Door,
    /// The session it asks for there.
    pub session_id: Option<&'a str>,
    /// The time, in seconds.
    pub now: f64,
}

/// What a verifier judges by.
#[derive(Debug, Clone)]
pub struct PassRules {
    /// The key of each gateway, by its name.
    pub gateways: HashMap<String, GatewayKey>,
    /// The origin of this server.
    pub audience: String,
    /// By how many seconds a clock may be off.
    pub clock_skew_s: i64,
    /// When the server started, in seconds.
    pub started_at: f64,
}

/// Judges the passes of the configured gateways for one server.
#[derive(Debug)]
pub struct PassVerifier {
    rules: PassRules,
    skew: u64,
    /// By how many seconds a gateway's clock may be ahead.
    ahead: u64,
    used: Mutex<UsedPasses>,
}

/// Whether any of the `Authorization` headers is meant to be a pass. If so, no
/// other kind of login may be looked at.
#[must_use]
pub fn carries_pass<S: AsRef<str>>(authorization: &[S]) -> bool {
    let is_meant = |value: &S| {
        let regex = SCHEME.as_ref();
        regex.is_some_and(|regex| regex.is_match(value.as_ref()))
    };
    authorization.iter().any(is_meant)
}

impl PassVerifier {
    /// A verifier that has seen no pass yet.
    #[must_use]
    pub fn new(rules: PassRules) -> Self {
        Self::remembering(rules, UsedPasses::new(MAX_USED_PASSES))
    }

    /// One with a table of used passes of its own.
    #[must_use]
    pub fn remembering(rules: PassRules, used: UsedPasses) -> Self {
        let skew = u64::try_from(rules.clock_skew_s).unwrap_or(0);
        Self {
            rules,
            skew: skew.min(MAX_PASS_SKEW_S),
            ahead: skew.min(MAX_PASS_AHEAD_S),
            used: Mutex::new(used),
        }
    }

    /// The pass of a request, if it opens the door now.
    ///
    /// `allow` is asked, once a pass has proved good, whether its gateway may
    /// have another lookup now. It is asked before the pass counts as used, so
    /// that no gateway can fill the table of used passes for the others.
    ///
    /// # Errors
    /// Why it opens nothing.
    pub fn verify(
        &self,
        request: &PassRequest<'_>,
        allow: impl FnOnce(&str) -> bool,
    ) -> Result<GatewayPass, PassRefused> {
        let [authorization] = request.authorization else {
            return Err(PassRefusal::Credentials.into());
        };
        if request.other_credentials {
            return Err(PassRefusal::Credentials.into());
        }
        let read = text::read(authorization)?;
        let key = self.rules.gateways.get(&read.pass.gateway);
        let key = key.ok_or(PassRefusal::Gateway)?;
        if !key.has_signed(read.signed.as_bytes(), &read.signature) {
            return Err(PassRefusal::Signature.into());
        }
        let said = read.pass;
        match self.judge(&said, request, allow) {
            None => Ok(said),
            Some(reason) => Err(PassRefused {
                reason,
                said: Some(Box::new(said)),
            }),
        }
    }

    // Seconds that every port reads exactly, so that no comparison rounds.
    #[allow(clippy::cast_precision_loss)]
    fn judge(
        &self,
        said: &GatewayPass,
        request: &PassRequest<'_>,
        allow: impl FnOnce(&str) -> bool,
    ) -> Option<PassRefusal> {
        let now = request.now;
        let until = said.expires_at + self.skew;
        let lifetime = said.expires_at.checked_sub(said.issued_at);
        if said.audience != self.rules.audience {
            Some(PassRefusal::Audience)
        } else if !lifetime.is_some_and(|s| (1..=MAX_PASS_LIFETIME_S).contains(&s)) {
            Some(PassRefusal::Lifetime)
        } else if said.issued_at as f64 > now + self.ahead as f64 {
            Some(PassRefusal::NotYet)
        } else if now >= until as f64 {
            Some(PassRefusal::Expired)
        } else if (said.issued_at as f64) < self.rules.started_at + self.ahead as f64 {
            // By the clock that is furthest ahead it may have been used already,
            // and the table of used ones begins empty.
            Some(PassRefusal::BeforeStart)
        } else if said.act != request.door {
            Some(PassRefusal::Door)
        } else if said.session_id.as_deref() != request.session_id {
            Some(PassRefusal::Session)
        } else if !allow(&said.gateway) {
            Some(PassRefusal::Rate)
        } else {
            let mut used = self.used.lock().unwrap_or_else(PoisonError::into_inner);
            used.take(&said.pass_id, until, now).err()
        }
    }

    /// How many used passes are remembered.
    #[cfg(test)]
    fn remembered(&self) -> usize {
        self.used.lock().unwrap().len()
    }
}
