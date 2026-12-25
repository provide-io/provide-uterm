// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! The crate version in `Cargo.toml` must equal the package's `VERSION` file,
//! which the repository's version-consistency check keeps in step with every
//! other port.

#[test]
fn cargo_version_matches_the_version_file() {
    let declared = include_str!("../VERSION").trim();
    assert_eq!(env!("CARGO_PKG_VERSION"), declared);
}
