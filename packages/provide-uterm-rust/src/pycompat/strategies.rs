// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! `proptest` strategies shared by the modules that carry JSON.

use proptest::prelude::*;
use serde_json::{Map, Number, Value};

/// Text biased towards characters the codecs treat specially.
pub(crate) fn text() -> impl Strategy<Value = String> {
    let ch = prop_oneof![
        any::<char>(),
        prop::sample::select(vec![
            '\0',
            '\u{2}',
            '\u{10}',
            '\u{7f}',
            '\u{2028}',
            '"',
            '\\',
            '{',
            ':',
            'é',
            '\u{1F600}'
        ]),
    ];
    prop::collection::vec(ch, 0..12).prop_map(String::from_iter)
}

/// Any JSON value a Python `json.dumps` could have produced (finite floats).
pub(crate) fn json() -> impl Strategy<Value = Value> {
    let leaf = prop_oneof![
        Just(Value::Null),
        any::<bool>().prop_map(Value::from),
        any::<i64>().prop_map(Value::from),
        any::<f64>().prop_filter_map("finite", |f| Number::from_f64(f).map(Value::Number)),
        text().prop_map(Value::from),
    ];
    leaf.prop_recursive(4, 32, 6, |inner| {
        prop_oneof![
            prop::collection::vec(inner.clone(), 0..6).prop_map(Value::from),
            prop::collection::vec((text(), inner), 0..6)
                .prop_map(|kv| Value::Object(kv.into_iter().collect())),
        ]
    })
}

/// Any JSON object.
pub(crate) fn object() -> impl Strategy<Value = Map<String, Value>> {
    prop::collection::vec((text(), json()), 0..6).prop_map(|entries| entries.into_iter().collect())
}
