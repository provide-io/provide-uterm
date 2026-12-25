// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Properties of the invite lifecycle.

use proptest::prelude::*;
use provide_uterm::tunnel::{
    hash_token, verify_token, InviteRecord, InviteRequest, MemStore, Store,
};
use serde_json::{json, Value};

proptest! {
    #[test]
    fn only_the_hashed_token_verifies(token in ".{1,64}", other in ".{0,64}") {
        let stored = hash_token(&token);
        prop_assert!(verify_token(&token, &stored));
        prop_assert_eq!(verify_token(&other, &stored), other == token);
    }

    #[test]
    fn invites_redeem_once_in_their_session(
        session in "[a-z0-9-]{1,32}",
        offered in any::<String>(),
        now in 0.0f64..1e10,
        life in 1.0f64..1e6,
    ) {
        let store = MemStore::new();
        let pair = store
            .issue_invites(InviteRequest {
                session_id: &session,
                share_token: "share",
                control_token: "control",
                tunnel_expires_at: now + life,
                now,
                issued_ip: None,
            })
            .unwrap();
        prop_assert!(store.consume_invite(&offered, &session, now).is_none());
        prop_assert!(store.consume_invite(&pair.share, &session, now).is_some());
        prop_assert!(store.consume_invite(&pair.share, &session, now).is_none());
    }

    #[test]
    fn arbitrary_stored_records_do_not_panic(
        session in any::<String>(),
        role in any::<String>(),
        expires in any::<f64>(),
        now in any::<f64>(),
    ) {
        let store = MemStore::new();
        let stored: Value = json!({"session_id": session, "role": role, "expires_at": expires});
        store.put_invite(hash_token("i"), InviteRecord::from_json(&stored));
        prop_assert!(store.consume_invite("i", &session, now).is_none());
    }
}
