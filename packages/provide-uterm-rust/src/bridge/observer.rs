// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Watching what a worker connection carries.

use serde_json::{Map, Value};

use super::{BoxError, LinkError};

/// Sees each connection's traffic, for example to record a session.
///
/// Calls run inline on the socket path and may come from another thread each
/// time: they must not block. An error ends the connection with that error,
/// and is raised before the bridge acts, so input whose recording failed is
/// never delivered. Every method does nothing by default.
#[allow(unused_variables)] // the names document the defaults.
pub trait Observer: Send + Sync {
    /// A connection attempt begins.
    fn attempt_started(&self) {}

    /// The socket is open and no frame has flowed yet.
    ///
    /// # Errors
    ///
    /// Ends the connection.
    fn connected(&self) -> Result<(), BoxError> {
        Ok(())
    }

    /// A frame was written. `payload` is its wire text; `frame` is the control
    /// frame, or `{"type": "term", "data": ...}` for terminal output.
    ///
    /// # Errors
    ///
    /// Ends the connection.
    fn frame_sent(&self, payload: &str, frame: &Map<String, Value>) -> Result<(), BoxError> {
        Ok(())
    }

    /// A message arrived, not yet decoded.
    ///
    /// # Errors
    ///
    /// Ends the connection.
    fn wire_received(&self, text: &str) -> Result<(), BoxError> {
        Ok(())
    }

    /// A control message was decoded and is about to be acted on. It can carry
    /// credentials, such as a `session_token`.
    ///
    /// # Errors
    ///
    /// Ends the connection.
    fn control_received(&self, message: &Map<String, Value>) -> Result<(), BoxError> {
        Ok(())
    }

    /// Terminal input was decoded and is about to be delivered.
    ///
    /// # Errors
    ///
    /// Ends the connection.
    fn input_received(&self, data: &str) -> Result<(), BoxError> {
        Ok(())
    }

    /// Offered regularly while connected when
    /// [`record_screens`](super::BridgeConfig::record_screens) is set.
    /// `screen` builds the snapshot frame a viewer would be sent, or `None`
    /// without a session; call it only when a screen is due.
    ///
    /// # Errors
    ///
    /// Ends the connection.
    fn record_settled_screen(
        &self,
        screen: &dyn Fn() -> Option<Map<String, Value>>,
    ) -> Result<(), BoxError> {
        Ok(())
    }

    /// The attempt is over: why it failed or what ended the connection, or
    /// `None` when the bridge is stopping.
    fn attempt_ended(&self, error: Option<&LinkError>) {}
}

/// The observer of a bridge configured without one.
pub(super) struct Unobserved;

impl Observer for Unobserved {}
