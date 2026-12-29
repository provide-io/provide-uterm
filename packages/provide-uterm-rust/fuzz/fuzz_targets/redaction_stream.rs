// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Terminal output through the default redaction rules: no panic, and an AWS
//! key id appended to any output does not survive.

#![no_main]

use std::sync::LazyLock;

use libfuzzer_sys::fuzz_target;
use provide_uterm::redaction::{default_rules, StreamRedactor};

static REDACTOR: LazyLock<StreamRedactor> =
    LazyLock::new(|| StreamRedactor::new(&default_rules()).expect("default rules fit the limits"));

const SECRET: &str = "AKIAIOSFODNN7EXAMPLE"; // pragma: allowlist secret

fuzz_target!(|data: &str| {
    let _ = REDACTOR.redact(data);
    assert!(!REDACTOR
        .redact(&format!("{data} {SECRET} "))
        .contains(SECRET));
});
