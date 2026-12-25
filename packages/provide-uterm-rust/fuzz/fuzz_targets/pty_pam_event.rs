// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! The PAM notification socket's bytes: no panic, no event without a user,
//! and one more event for one more line.

#![no_main]

use libfuzzer_sys::fuzz_target;
use provide_uterm::pty::{parse_event, read_events, NOTIFY_MAX_DISCARD};
use tokio::runtime::{Builder, Runtime};

thread_local! {
    // The reader needs a clock for its timeout.
    static RUNTIME: Option<Runtime> = Builder::new_current_thread().enable_time().build().ok();
}

fn events(input: &[u8]) -> Vec<String> {
    let mut names = Vec::new();
    RUNTIME.with(|runtime| {
        let runtime = runtime.as_ref().expect("a runtime");
        runtime.block_on(read_events(input, |event| {
            assert!(!event.username.is_empty());
            names.push(event.username);
            std::future::ready(())
        }));
    });
    names
}

fuzz_target!(|data: &[u8]| {
    let _ = parse_event(data);
    let mut names = events(data);
    if data.len() < NOTIFY_MAX_DISCARD {
        let extended = [data, b"\n{\"event\":\"close\",\"username\":\"last\"}\n"].concat();
        names.push("last".into());
        assert_eq!(events(&extended), names);
    }
});
