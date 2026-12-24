// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! `CPython`-exact helpers shared by the ported modules.
//!
//! The reference implementation is Python, and several of its wire surfaces
//! depend on details other runtimes spell differently: `json.dumps` byte
//! output, `repr()` of floats and strings, and `round()` tie-breaking.

mod json;
mod repr;
mod rounding;

#[cfg(test)]
pub(crate) mod strategies;
#[cfg(test)]
mod tests;

pub(crate) use json::replace_lone_surrogates;
pub use json::{dumps, dumps_map, json_float, loads, DumpsOptions};
pub use repr::{float_repr, str_repr};
pub use rounding::{round, round_to};
