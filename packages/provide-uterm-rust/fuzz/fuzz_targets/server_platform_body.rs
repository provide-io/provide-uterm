// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Bodies of the graphical target routes: any JSON is read or refused, and the
//! tenant is never the client's to say.

#![no_main]

use libfuzzer_sys::fuzz_target;
use provide_uterm::pycompat::loads;
use provide_uterm::server::GraphicalTargetBody;

fuzz_target!(|body: &str| {
    let Ok(body) = loads(body) else {
        return;
    };
    if let Ok(read) = GraphicalTargetBody::read(&body) {
        assert!(read.definition.tenant_id.is_empty());
    }
});
