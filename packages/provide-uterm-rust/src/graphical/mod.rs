// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Graphical targets: where a remote console is, how to reach it, and which
//! tenant may see it.
//!
//! The C# port is canonical for this model and Python's reading of it is the
//! shared corpus. A [`Definition`] lives in a tenant-scoped [`Registry`];
//! every read and write is gated by a [`Scope`] derived from the authenticated
//! principal, never from client input. [`InMemoryRegistry`] is volatile;
//! [`ControlPlaneRegistry`] keeps runtime targets in the control plane.
//!
//! A [`Definition`] holds secrets and is for the server's own use. It does not
//! serialise and its `Debug` hides them; what leaves the server is a
//! [`PublicDefinition`], from which they have been stripped.

mod control_plane_registry;
mod endpoint;
mod error;
mod model;
mod registry;
mod scope;

pub use control_plane_registry::ControlPlaneRegistry;
pub use endpoint::{parse_litevirt_endpoint, parse_rfb_endpoint};
pub use error::{ErrorCode, GraphicalError};
pub use model::{Definition, Protocol, PublicDefinition};
pub use registry::{InMemoryRegistry, Registry};
pub use scope::Scope;

/// The create and update body keys the REST surface accepts.
pub const PAYLOAD_KEYS: [&str; 14] = [
    "tenant_id",
    "target_id",
    "display_name",
    "protocol",
    "endpoint",
    "secret",
    "width",
    "height",
    "ca_secret_ref",
    "client_cert_secret_ref",
    "client_key_secret_ref",
    "is_system",
    "is_static",
    "config",
];

/// REST error code: the payload is malformed.
pub const ERR_INVALID_PAYLOAD: &str = "graphical_target_invalid";
/// REST error code: the target id is taken.
pub const ERR_ALREADY_EXISTS: &str = "graphical_target_exists";
/// REST error code: no such target.
pub const ERR_NOT_FOUND: &str = "graphical_target_not_found";
/// REST error code: the target is seeded from configuration.
pub const ERR_IMMUTABLE: &str = "graphical_target_immutable";
/// REST error code: a concurrent change won.
pub const ERR_CONFLICT: &str = "graphical_target_conflict";
/// REST error code: the registry is closed.
pub const ERR_UNAVAILABLE: &str = "graphical_target_unavailable";
/// REST error code: the storage backend failed.
pub const ERR_BACKEND: &str = "graphical_target_backend_error";
/// REST error code: the client tried to choose a tenant.
pub const ERR_TENANT_MANAGED: &str = "tenant_managed";
/// REST error code: the body and path name different targets.
pub const ERR_TARGET_ID_MISMATCH: &str = "target_id_mismatch";

#[cfg(test)]
mod tests;
#[cfg(test)]
mod tests_failures;
#[cfg(test)]
mod tests_golden;
