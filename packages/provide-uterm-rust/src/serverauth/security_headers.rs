// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! The security headers of every HTTP response.

use crate::serverconfig::{SecurityConfig, SecurityMode};

const CONTENT_TYPE_OPTIONS: &str = "nosniff";

/// The headers to add, in order. A setting replaces the mode's default; an
/// empty one drops the header. `dev` mode adds only `nosniff` by itself.
#[must_use]
pub fn resolve_security_headers(config: &SecurityConfig) -> Vec<(&'static str, String)> {
    let strict = config.mode == SecurityMode::Strict;
    let table: [(&'static str, &Option<String>, &str, bool); 6] = [
        (
            "Content-Security-Policy",
            &config.csp,
            "default-src 'self'; script-src 'self' cdn.jsdelivr.net; \
             style-src 'self' 'unsafe-inline' cdn.jsdelivr.net fonts.googleapis.com; \
             font-src fonts.gstatic.com; connect-src 'self' ws: wss:; img-src 'self' data:",
            strict,
        ),
        (
            "Strict-Transport-Security",
            &config.hsts,
            "max-age=63072000; includeSubDomains",
            strict,
        ),
        ("X-Frame-Options", &config.x_frame_options, "DENY", strict),
        (
            "X-Content-Type-Options",
            &config.x_content_type_options,
            CONTENT_TYPE_OPTIONS,
            true,
        ),
        (
            "Referrer-Policy",
            &config.referrer_policy,
            "strict-origin-when-cross-origin",
            strict,
        ),
        (
            "Permissions-Policy",
            &config.permissions_policy,
            "camera=(), microphone=(), geolocation=()",
            strict,
        ),
    ];
    table
        .into_iter()
        .filter_map(|(header, setting, default, by_default)| match setting {
            Some(value) => (!value.is_empty()).then(|| (header, value.clone())),
            None => by_default.then(|| (header, default.to_owned())),
        })
        .collect()
}
