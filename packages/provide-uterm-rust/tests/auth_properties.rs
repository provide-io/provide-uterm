// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Properties of public-key parsing.

use base64::engine::general_purpose::STANDARD;
use base64::Engine as _;
use proptest::prelude::*;
use provide_uterm::auth::{fingerprint_from_openssh_blob, parse_authorized_keys_line};

proptest! {
    #[test]
    fn arbitrary_input_does_not_panic(line in any::<String>(), blob: Vec<u8>) {
        let _ = parse_authorized_keys_line(&line);
        let _ = fingerprint_from_openssh_blob(&blob);
    }

    #[test]
    fn text_and_wire_forms_agree(wire in prop::collection::vec(any::<u8>(), 1..256)) {
        // A wire blob starts with a length prefix, never ASCII text or space.
        let wire: Vec<u8> = [0, 0].into_iter().chain(wire).chain([1]).collect();
        let line = format!("ssh-ed25519 {} user@host", STANDARD.encode(&wire));
        let fingerprint = fingerprint_from_openssh_blob(&wire).unwrap();
        prop_assert_eq!(&fingerprint_from_openssh_blob(line.as_bytes()).unwrap(), &fingerprint);
        prop_assert_eq!(parse_authorized_keys_line(&line).unwrap().fingerprint, fingerprint);
    }
}
