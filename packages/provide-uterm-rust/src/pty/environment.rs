// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! The environment of a program that the server starts for a session.
//! Reference `environment.py`.
//!
//! Whoever may type in the session can read all of it. The server's own holds
//! signing keys, bearer tokens and API keys, so of it a program gets only what
//! is named here. No rule may let a `UTERM_*` name through.

use std::collections::BTreeMap;
use std::ffi::{OsStr, OsString};
use std::path::Path;

use super::ResolvedUser;

/// Names and values, as a program is given them.
pub(crate) type Environment = BTreeMap<OsString, OsString>;

const FROM_THE_SERVER: [&str; 14] = [
    "PATH",
    "LANG",
    "TZ",
    "TMPDIR",
    "TMP",
    "TEMP",
    "TERM",
    // Windows: a program may not start, or not find its libraries, without.
    "SYSTEMROOT",
    "SYSTEMDRIVE",
    "COMSPEC",
    "WINDIR",
    "APPDATA",
    "LOCALAPPDATA",
    "USERPROFILE",
];
const OF_THE_USER: [&str; 4] = ["HOME", "SHELL", "USER", "LOGNAME"];

/// What a session adds to the server's environment.
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct Additions<'a> {
    /// What the PAM login set.
    pub(crate) pam: Option<&'a BTreeMap<String, String>>,
    /// Whom the program runs as, if that is not the server's own user.
    pub(crate) user: Option<&'a ResolvedUser>,
    /// The `env` of the session's configuration.
    pub(crate) configured: Option<&'a BTreeMap<String, String>>,
    pub(crate) capture_socket: Option<&'a str>,
    pub(crate) capture_library: Option<&'a Path>,
    pub(crate) darwin: bool,
}

/// The environment of a session's program; what comes later wins.
pub(crate) fn child_environment(
    server: impl IntoIterator<Item = (OsString, OsString)>,
    additions: Additions<'_>,
) -> Environment {
    let mut env = Environment::new();
    let mut home = Environment::new();
    for (name, value) in server {
        let is = |known: &&str| name == **known;
        if OF_THE_USER.iter().any(is) {
            home.insert(name, value);
        } else if FROM_THE_SERVER.iter().any(is) || is_locale(&name) {
            env.insert(name, value);
        }
    }
    env.extend(pairs(additions.pam));
    if let Some(user) = additions.user {
        let of_the_user = [&user.home, &user.shell, &user.name, &user.name];
        home = OF_THE_USER
            .into_iter()
            .zip(of_the_user)
            .map(|(name, value)| (name.into(), value.into()))
            .collect();
    }
    env.extend(home);
    env.extend(pairs(additions.configured));
    if let Some(socket) = additions.capture_socket {
        env.insert("UTERM_CAPTURE_SOCKET".into(), socket.into());
        if let Some(library) = additions.capture_library {
            if additions.darwin {
                env.insert("DYLD_INSERT_LIBRARIES".into(), library.into());
                env.insert("DYLD_FORCE_FLAT_NAMESPACE".into(), "1".into());
            } else {
                env.insert("LD_PRELOAD".into(), library.into());
            }
        }
    }
    env
}

fn is_locale(name: &OsStr) -> bool {
    name.as_encoded_bytes().starts_with(b"LC_")
}

fn pairs(
    vars: Option<&BTreeMap<String, String>>,
) -> impl Iterator<Item = (OsString, OsString)> + '_ {
    vars.into_iter()
        .flatten()
        .map(|(name, value)| (name.into(), value.into()))
}
