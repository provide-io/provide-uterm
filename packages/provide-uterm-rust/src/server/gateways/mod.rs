// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! People who log in through an SSH gateway: what a server needs for it, and its
//! doors. The design is `docs/ard-ssh-gateway-login.md`; the corpus
//! `gatewaylogin` holds every port to it.

mod keys;
mod logins;
mod routes;
mod startup;

#[cfg(test)]
mod tests;

pub(super) use logins::{
    GatewayLogin, GatewayLogins, Knock, Visit, KEY_ENDED_CLOSE_CODE, RECHECK_EVERY,
};
pub(super) use routes::{routes, ThroughGateway};
pub use startup::{validate_gateways, GatewaySettingsError};
