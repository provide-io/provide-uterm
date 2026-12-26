// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Socket abstractions, so the hub is testable without a network (Go
//! `hub/ws.go`).
//!
//! The hub stores [`BrowserConn`] and [`WorkerConn`] handles and compares them
//! by identity: two handles are equal only when they are clones of one handle.

use std::fmt;
use std::hash::{Hash, Hasher};
use std::sync::Arc;

use async_trait::async_trait;

use super::eventbus::Event;
use super::ext::PrincipalRef;

/// A socket write or close failed.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("socket error: {0}")]
pub struct SocketError(pub String);

/// The browser side of a dashboard connection.
#[async_trait]
pub trait BrowserSocket: Send + Sync {
    /// Writes an already encoded frame. The hub bounds the wait and drops the
    /// future when it runs out.
    ///
    /// # Errors
    /// When the socket is dead; the hub then forgets the browser.
    async fn send_text(&self, payload: &str) -> Result<(), SocketError>;

    /// Closes the connection with a WebSocket close code.
    ///
    /// # Errors
    /// When the close frame could not be written.
    async fn close(&self, _code: u16, _reason: &str) -> Result<(), SocketError> {
        Ok(())
    }

    /// Who authenticated on this connection.
    fn principal(&self) -> Option<PrincipalRef> {
        None
    }

    /// Who a resume token is given to, or shown by, over this connection.
    /// `None` where nobody is known by name.
    fn holder(&self) -> Option<String> {
        None
    }

    /// Whether it is there to watch a public session of a tenant that its person
    /// is not of. It gets the terminal, and neither meets the people in the
    /// session nor hears what they are about to do.
    fn only_watches(&self) -> bool {
        false
    }
}

/// The worker side of a terminal session.
#[async_trait]
pub trait WorkerSocket: Send + Sync {
    /// Writes an already encoded frame.
    ///
    /// # Errors
    /// When the socket is dead; the hub then detaches it.
    async fn send_text(&self, payload: &str) -> Result<(), SocketError>;

    /// Closes the connection with a WebSocket close code.
    ///
    /// # Errors
    /// When the close frame could not be written.
    async fn close(&self, _code: u16, _reason: &str) -> Result<(), SocketError> {
        Ok(())
    }

    /// The binary tunnel surface, for a worker speaking that protocol.
    fn tunnel(&self) -> Option<&dyn TunnelSender> {
        None
    }
}

/// Outbound half of a binary tunnel. The socket does the framing.
#[async_trait]
pub trait TunnelSender: Send + Sync {
    /// Sends raw PTY input.
    ///
    /// # Errors
    /// When the socket is dead.
    async fn send_input(&self, data: &str) -> Result<(), SocketError>;

    /// Sends an HTTP-inspect control on the HTTP side channel.
    ///
    /// # Errors
    /// When the socket is dead.
    async fn send_http_control(&self, msg: &Event) -> Result<(), SocketError>;
}

macro_rules! handle {
    ($(#[$doc:meta])* $name:ident, $socket:ident) => {
        $(#[$doc])*
        #[derive(Clone)]
        pub struct $name(Arc<dyn $socket>);

        impl $name {
            /// Wraps a socket. Clone the handle to refer to the same connection.
            pub fn new(socket: impl $socket + 'static) -> Self {
                Self(Arc::new(socket))
            }

            /// Wraps an already shared socket.
            #[must_use]
            pub fn from_arc(socket: Arc<dyn $socket>) -> Self {
                Self(socket)
            }

            /// The socket.
            #[must_use]
            pub fn socket(&self) -> &dyn $socket {
                &*self.0
            }

            /// The allocation's address: unique while any handle lives, and
            /// every table keyed by a handle holds one.
            fn address(&self) -> *const () {
                Arc::as_ptr(&self.0).cast()
            }
        }

        impl PartialEq for $name {
            fn eq(&self, other: &Self) -> bool {
                std::ptr::eq(self.address(), other.address())
            }
        }

        impl Eq for $name {}

        impl Hash for $name {
            fn hash<H: Hasher>(&self, state: &mut H) {
                self.address().hash(state);
            }
        }

        impl fmt::Debug for $name {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                write!(f, concat!(stringify!($name), "({:p})"), self.address())
            }
        }
    };
}

handle!(
    /// A browser connection, compared by identity.
    BrowserConn,
    BrowserSocket
);
handle!(
    /// A worker connection, compared by identity.
    WorkerConn,
    WorkerSocket
);

struct Recipient {
    principal: Option<PrincipalRef>,
    only_watches: bool,
}

#[async_trait]
impl BrowserSocket for Recipient {
    async fn send_text(&self, _payload: &str) -> Result<(), SocketError> {
        Err(SocketError("not a connection".to_owned()))
    }

    fn principal(&self) -> Option<PrincipalRef> {
        self.principal.clone()
    }

    fn only_watches(&self) -> bool {
        self.only_watches
    }
}

impl BrowserConn {
    /// A handle that only names who is reading, for redacting a REST response
    /// by the policy of its requester. Nothing can be sent to it.
    #[must_use]
    pub fn recipient(principal: Option<PrincipalRef>) -> Self {
        Self::new(Recipient {
            principal,
            only_watches: false,
        })
    }

    /// As [`Self::recipient`], for somebody who only watches the session
    /// ([`BrowserSocket::only_watches`]).
    #[must_use]
    pub fn onlooker(principal: Option<PrincipalRef>) -> Self {
        Self::new(Recipient {
            principal,
            only_watches: true,
        })
    }
}
