// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! WebSocket frame schemas.
//!
//! The source of truth for wire shapes is the Pydantic module
//! `provide.uterm.bridge.schemas`; each struct mirrors one model of its
//! `AnyFrame` union, discriminated by `type`.
//!
//! Serialisation follows `model_dump(exclude_none=True)`: required fields
//! always appear, `None` optionals never do. Unknown fields follow each
//! model's policy: rejected by most, dropped by [`HelloFrame`], and kept in
//! `extra` by [`IdentityFrame`], [`StatusFrame`], [`PresenceUpdateFrame`] and
//! [`PresenceSyncFrame`].
//!
//! `Debug` output redacts session tokens and signatures.
//!
//! Known deviations, shared with the Go port:
//!
//! - The Python builders for snapshot, analysis and hijack-state frames emit
//!   explicit nulls for unset optionals; here those keys are omitted.
//!   Consumers treat absent and null alike.
//! - Decoding does not insist on required fields or enum values. A missing
//!   required field takes the struct's [`Default`].

mod builders;
mod codec;
mod schema;

#[cfg(test)]
mod tests;

pub use builders::*;
pub use codec::{decode_frame, encode_frame, AnyFrame, Frame, FrameError};
pub use schema::*;

/// A JSON object.
pub type Payload = serde_json::Map<String, serde_json::Value>;
