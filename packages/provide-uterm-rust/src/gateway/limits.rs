// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! What a gateway allows: where it may listen, how many clients it takes and
//! how much each of them may use.

use std::collections::HashMap;
use std::net::IpAddr;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use super::GatewayError;
use crate::defaults::WS_OPEN_TIMEOUT;
use crate::transports::{DEFAULT_MAX_MESSAGE_BYTES, MAX_MESSAGE_BYTES_LIMIT};

const MAX_CONNECTIONS_LIMIT: usize = 65_536;
const MAX_SHORT_TIMEOUT: Duration = Duration::from_secs(10 * 60);
const MAX_IDLE_TIMEOUT: Duration = Duration::from_secs(30 * 24 * 60 * 60);

/// Whether `host` only accepts connections from this machine.
#[must_use]
pub fn is_loopback_bind_host(host: &str) -> bool {
    let host = host.trim().trim_matches(['[', ']']).to_lowercase();
    if host == "localhost" {
        return true;
    }
    match host.parse::<IpAddr>() {
        Ok(ip) => ip.to_canonical().is_loopback(),
        Err(_) => false,
    }
}

/// Bounds on what telnet clients may use.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GatewayLimits {
    /// Connections at once.
    pub max_connections: usize,
    /// Connections at once from one address.
    pub max_connections_per_ip: usize,
    /// How long a session may go without a byte in either direction.
    pub idle_timeout: Duration,
    /// How long one write may take, to the client as to the upstream.
    pub write_timeout: Duration,
    /// How long opening the upstream WebSocket may take.
    pub connect_timeout: Duration,
    /// Largest upstream message; a larger one ends that WebSocket.
    pub max_message_bytes: usize,
}

impl Default for GatewayLimits {
    fn default() -> Self {
        Self {
            max_connections: 256,
            max_connections_per_ip: 32,
            idle_timeout: Duration::from_secs(60 * 60),
            write_timeout: Duration::from_secs(30),
            connect_timeout: Duration::from_secs_f64(WS_OPEN_TIMEOUT),
            max_message_bytes: DEFAULT_MAX_MESSAGE_BYTES,
        }
    }
}

impl GatewayLimits {
    pub(super) fn validate(&self) -> Result<(), GatewayError> {
        let counts = [
            (
                "max_connections",
                self.max_connections,
                MAX_CONNECTIONS_LIMIT,
            ),
            (
                "max_connections_per_ip",
                self.max_connections_per_ip,
                MAX_CONNECTIONS_LIMIT,
            ),
            (
                "max_message_bytes",
                self.max_message_bytes,
                MAX_MESSAGE_BYTES_LIMIT,
            ),
        ];
        for (name, value, max) in counts {
            if value == 0 || value > max {
                return Err(GatewayError::invalid(name, format!("must be 1..={max}")));
            }
        }
        for (name, value, max) in [
            ("idle_timeout", self.idle_timeout, MAX_IDLE_TIMEOUT),
            ("write_timeout", self.write_timeout, MAX_SHORT_TIMEOUT),
            ("connect_timeout", self.connect_timeout, MAX_SHORT_TIMEOUT),
        ] {
            if value.is_zero() || value > max {
                return Err(GatewayError::invalid(
                    name,
                    format!("must be positive and at most {}s", max.as_secs()),
                ));
            }
        }
        Ok(())
    }
}

/// Counts connections, in all and per address.
#[derive(Debug, Clone)]
pub struct ConnectionLimiter {
    max_total: usize,
    max_per_ip: usize,
    /// Addresses with at least one connection.
    active: Arc<Mutex<HashMap<IpAddr, usize>>>,
}

impl ConnectionLimiter {
    /// A limiter for one listener.
    #[must_use]
    pub fn new(max_total: usize, max_per_ip: usize) -> Self {
        Self {
            max_total,
            max_per_ip,
            active: Arc::default(),
        }
    }

    pub(super) fn of(limits: &GatewayLimits) -> Self {
        Self::new(limits.max_connections, limits.max_connections_per_ip)
    }

    /// Takes a slot for a connection from `ip`, or `None` when it is over a
    /// limit. Dropping the slot gives it back.
    #[must_use]
    pub fn admit(&self, ip: IpAddr) -> Option<ConnectionSlot> {
        let ip = ip.to_canonical();
        let mut active = self.active.lock().unwrap_or_else(PoisonError::into_inner);
        let from_ip = active.get(&ip).copied().unwrap_or(0);
        if from_ip >= self.max_per_ip || active.values().sum::<usize>() >= self.max_total {
            return None;
        }
        active.insert(ip, from_ip + 1);
        Some(ConnectionSlot {
            ip,
            active: Arc::clone(&self.active),
        })
    }

    /// Connections from `ip` right now.
    #[must_use]
    pub fn count(&self, ip: IpAddr) -> usize {
        let active = self.active.lock().unwrap_or_else(PoisonError::into_inner);
        active.get(&ip.to_canonical()).copied().unwrap_or(0)
    }

    /// Addresses tracked right now.
    #[must_use]
    pub fn tracked(&self) -> usize {
        self.active
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .len()
    }
}

/// One admitted connection.
#[derive(Debug)]
pub struct ConnectionSlot {
    ip: IpAddr,
    active: Arc<Mutex<HashMap<IpAddr, usize>>>,
}

impl Drop for ConnectionSlot {
    fn drop(&mut self) {
        let mut active = self.active.lock().unwrap_or_else(PoisonError::into_inner);
        match active.get_mut(&self.ip) {
            Some(count) if *count > 1 => *count -= 1,
            _ => {
                active.remove(&self.ip);
            }
        }
    }
}
