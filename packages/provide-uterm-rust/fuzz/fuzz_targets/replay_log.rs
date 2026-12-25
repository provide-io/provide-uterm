// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! A session log file of arbitrary bytes, replayed and rebuilt: no panic, no
//! pause longer than the cap.

#![no_main]

use libfuzzer_sys::fuzz_target;
use provide_uterm::replay::{rebuild_raw_stream, replay_log, ReplayOptions, MAX_FRAME_DELAY};

fuzz_target!(|data: &[u8]| {
    let base = std::env::temp_dir().join(format!("uterm-fuzz-replay-{}", std::process::id()));
    let (log, raw) = (base.with_extension("jsonl"), base.with_extension("raw"));
    if std::fs::write(&log, data).is_err() {
        return;
    }
    let options = ReplayOptions {
        sleep: Box::new(|delay| assert!(delay <= MAX_FRAME_DELAY)),
        on_corrupt_line: Box::new(|_, _| {}),
        ..ReplayOptions::default()
    };
    let _ = replay_log(&log, &mut std::io::sink(), options);
    let _ = rebuild_raw_stream(&log, &raw);
});
