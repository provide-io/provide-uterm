// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Which failures to start a connector are there to stay. Reference
//! `_classify_run_error`: what is wrong with the configuration is, and so is a
//! server that says no to the request itself; whatever else is wrong with the
//! other side may be over the next time, a refused login included.

use tokio_tungstenite::tungstenite;

use super::{ConnectorError, EgressBlocked};
use crate::transports::TransportError;

/// Statuses with which a WebSocket server refuses for good.
const PERMANENT_STATUSES: [u16; 3] = [401, 403, 404];

impl ConnectorError {
    /// Whether starting a connector with the same configuration once more
    /// would fail the same way.
    #[must_use]
    pub fn is_permanent(&self) -> bool {
        match self {
            Self::UnknownType(_)
            | Self::UnknownKeys { .. }
            | Self::InvalidConfig(_)
            | Self::InvalidMode(_)
            | Self::Size(_) => true,
            // No answer from the name service is one that may still come.
            Self::Blocked(blocked) => !matches!(blocked, EgressBlocked::Unresolved(_)),
            #[cfg(unix)]
            Self::Local(error) => error.is_misconfigured(),
            Self::Transport(error) => transport(error),
            Self::Busy => false,
        }
    }
}

fn transport(error: &TransportError) -> bool {
    match error {
        TransportError::InvalidParameter { .. } => true,
        TransportError::Connect { source, .. } => source
            .downcast_ref::<tungstenite::Error>()
            .is_some_and(websocket),
        _ => false,
    }
}

fn websocket(error: &tungstenite::Error) -> bool {
    match error {
        tungstenite::Error::Http(answer) => PERMANENT_STATUSES.contains(&answer.status().as_u16()),
        // A certificate nobody here trusts.
        tungstenite::Error::Io(error) => matches!(
            error.get_ref().and_then(|inner| inner.downcast_ref()),
            Some(rustls::Error::InvalidCertificate(_))
        ),
        _ => false,
    }
}
