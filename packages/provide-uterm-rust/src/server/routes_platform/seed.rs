// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! The graphical targets of the configuration.

use serde_json::Value;

use super::random_id;
use crate::graphical::{Definition, GraphicalError, Protocol, Registry};
use crate::pycompat::strip;
use crate::serverconfig::GraphicalTargetConfig;

/// The largest side of a screen; the configuration's are clamped to it.
const MAX_DIMENSION: u32 = 8192;
const DEFAULT_WIDTH: u32 = 640;
const DEFAULT_HEIGHT: u32 = 480;
/// A target address that asks for TLS.
const RFB_OVER_TLS: &str = "rfbs://";

/// Why a configured graphical target cannot be offered.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum SeedError {
    /// No such protocol.
    #[error("unsupported graphical target protocol: {0}")]
    Protocol(String),
    /// The protocol needs an address and there is none.
    #[error("graphical target requires target_address for {protocol} protocol: {target_id}")]
    MissingAddress {
        /// The protocol.
        protocol: &'static str,
        /// The target.
        target_id: String,
    },
    /// The registry refused the target.
    #[error("graphical target {target_id}: {error}")]
    Refused {
        /// The target.
        target_id: String,
        /// Why.
        error: GraphicalError,
    },
    /// An id could not be made up.
    #[error("no random target id: {0}")]
    Random(String),
}

/// Puts the enabled targets of the configuration into a registry, as targets
/// nobody can change. Do this before the server is built; see
/// [`ServerBuilder::graphical`](crate::server::ServerBuilder::graphical).
///
/// # Errors
///
/// The first target that cannot be offered. Those before it are.
pub fn seed_graphical_targets(
    targets: &[GraphicalTargetConfig],
    registry: &dyn Registry,
) -> Result<(), SeedError> {
    for target in targets.iter().filter(|target| target.enabled) {
        let definition = definition(target)?;
        let added = registry.add_static(&definition);
        added.map_err(|error| SeedError::Refused {
            target_id: definition.target_id,
            error,
        })?;
    }
    Ok(())
}

fn definition(target: &GraphicalTargetConfig) -> Result<Definition, SeedError> {
    let name = strip(&target.protocol).to_lowercase();
    let protocol = if name.is_empty() {
        Protocol::Rfb
    } else {
        Protocol::parse(&name).ok_or_else(|| SeedError::Protocol(target.protocol.clone()))?
    };
    let address = strip(&target.target_address);
    if protocol != Protocol::Memory && address.is_empty() {
        return Err(SeedError::MissingAddress {
            protocol: protocol.as_str(),
            target_id: target.target_id.clone(),
        });
    }
    let mut target_id = strip(&target.target_id).to_owned();
    if target_id.is_empty() {
        target_id = random_id("gt-").map_err(|error| SeedError::Random(error.to_string()))?;
    }
    let mut config = target.config.0.clone();
    if let Some(vm_name) = target.vm_name.as_ref().filter(|name| !name.is_empty()) {
        let vm_name = || Value::from(vm_name.as_str());
        config.entry("vm_name").or_insert_with(vm_name);
    }
    let secure = address
        .split_at_checked(RFB_OVER_TLS.len())
        .filter(|(scheme, _)| scheme.eq_ignore_ascii_case(RFB_OVER_TLS));
    let endpoint = match (protocol, secure) {
        (Protocol::Memory, _) => None,
        (Protocol::Rfb, Some((_, rest))) => {
            config.entry("tls").or_insert(true.into());
            Some(format!("rfb://{rest}"))
        }
        _ => Some(address.to_owned()),
    };
    let display_name = if strip(&target.name).is_empty() {
        target_id.clone()
    } else {
        target.name.clone()
    };
    Ok(Definition {
        target_id,
        tenant_id: strip(&target.tenant_id).to_owned(),
        display_name,
        protocol: protocol.as_str().to_owned(),
        endpoint,
        width: side(target.width, DEFAULT_WIDTH),
        height: side(target.height, DEFAULT_HEIGHT),
        is_system: true,
        is_static: true,
        config,
        ..Definition::default()
    })
}

fn side(pixels: u32, default: u32) -> i64 {
    let pixels = if pixels == 0 { default } else { pixels };
    pixels.min(MAX_DIMENSION).into()
}
