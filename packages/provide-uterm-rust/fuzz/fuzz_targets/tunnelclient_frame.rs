// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Inbound tunnel messages: the frame, control and action decoders.
#![no_main]

use libfuzzer_sys::fuzz_target;
use provide_uterm::tunnelclient::{
    decode_action_message, decode_control, decode_frame, encode_frame,
};

fuzz_target!(|data: &[u8]| {
    if let Ok(frame) = decode_frame(data) {
        assert_eq!(
            encode_frame(frame.channel, &frame.payload, frame.flags),
            data
        );
        let _ = decode_control(&frame.payload);
    }
    let _ = decode_action_message(false, data);
    let _ = decode_action_message(true, data);
});
