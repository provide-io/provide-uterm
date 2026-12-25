// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Generated litevirt gRPC bindings.
//!
//! Committed output of `tonic-prost-build` 0.14 over the Go port's
//! `vnc/gen/litevirt/v1/vnc.proto`, so building needs neither `protoc` nor a
//! build script. To regenerate, run this from a throwaway crate, once with
//! `client = true` and once with `false`, and prepend the header lines:
//!
//! ```ignore
//! let mut builder = tonic_prost_build::configure();
//! if !client {
//!     builder = builder.extern_path(
//!         ".litevirt.v1.VNCData",
//!         "crate::vnc::gen::litevirt_v1::VncData",
//!     );
//! }
//! builder
//!     .build_client(client)
//!     .build_server(!client)
//!     .build_transport(false)
//!     .bytes(".")
//!     .compile_protos(&["litevirt/v1/vnc.proto"], &["."])?;
//! ```

// Generated code: its shape is prost's and tonic's, not ours to lint.
#[allow(clippy::pedantic, missing_docs, unreachable_pub)]
pub(super) mod litevirt_v1;

/// The service side, which only the in-test litevirt servers implement.
#[cfg(test)]
// Generated code, as above.
#[allow(clippy::pedantic, missing_docs, unreachable_pub)]
pub(super) mod litevirt_v1_server;
