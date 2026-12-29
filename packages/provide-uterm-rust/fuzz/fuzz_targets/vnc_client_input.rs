// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Browser input through the relay filter: a caller without permission gets
//! nothing through that the reading messages alone would not produce.
#![no_main]

use libfuzzer_sys::fuzz_target;
use provide_uterm::vnc::{filter_rfb_input, Pressed, RelayPrincipal, StrictPolicyEngine};

fuzz_target!(|data: (bool, bool, &[u8])| {
    let (leased, handshaken, body) = data;
    let handshake: &[u8] = if handshaken {
        b"RFB 003.008\n\x01\x01"
    } else {
        b""
    };
    let input = [handshake, body].concat();
    let who = RelayPrincipal {
        session_id: "s",
        lease_id: if leased { "lease" } else { "" },
        principal_id: "p",
        principal_role: "operator",
    };
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_time()
        .build()
        .unwrap();
    runtime.block_on(async {
        let mut out = Vec::new();
        let policy = Some(&StrictPolicyEngine as _);
        let _ = filter_rfb_input(
            &mut out,
            &input[..],
            policy,
            &who,
            &Pressed::default(),
            || (),
        )
        .await;
        assert!(out.len() <= input.len());
        if !leased {
            // What got through is a stream of reading messages only, so with
            // the lease it passes unchanged.
            let who = RelayPrincipal {
                lease_id: "lease",
                ..who
            };
            let mut again = Vec::new();
            let _ = filter_rfb_input(
                &mut again,
                &out[..],
                policy,
                &who,
                &Pressed::default(),
                || (),
            )
            .await;
            assert_eq!(again, out);
            let mut unleased = Vec::new();
            let _ = filter_rfb_input(
                &mut unleased,
                &out[..],
                None,
                &who,
                &Pressed::default(),
                || (),
            )
            .await;
            assert_eq!(unleased, out);
        }
    });
});
