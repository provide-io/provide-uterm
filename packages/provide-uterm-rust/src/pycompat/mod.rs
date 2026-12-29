// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! `CPython`-exact helpers shared by the ported modules.
//!
//! The reference implementation is Python, and several of its wire surfaces
//! depend on details other runtimes spell differently: `json.dumps` byte
//! output, `repr()` of floats and strings, and `round()` tie-breaking.

mod json;
mod number;
mod repr;
mod rounding;
mod statistics;
mod text;
mod url;
mod value;

#[cfg(test)]
pub(crate) mod nestingcorpus;
#[cfg(test)]
pub(crate) mod strategies;
#[cfg(test)]
mod tests;
#[cfg(test)]
mod tests_corpora;

pub use json::{
    dumps, dumps_bounded, dumps_map, dumps_map_bounded, json_float, loads, DumpsLimits,
    DumpsOptions, MAX_NESTING,
};
pub(crate) use json::{
    has_lone_surrogate, json_number, loads_deep, loads_strict, nesting, replace_lone_surrogates,
    spelled_out, PARSER_MAX_NESTING,
};
pub(crate) use number::{
    int_text, lax_flag, lax_int, lax_int_text, lax_number, parse_float, parse_int,
};
pub use repr::{float_repr, str_repr};
pub use rounding::{round, round_to};
pub(crate) use statistics::variance;
pub(crate) use text::{is_py_space, split_word, strip, words};
pub(crate) use url::{bare_url, display_url, split_scheme};
pub(crate) use value::{repr_value, str_value, truthy};
