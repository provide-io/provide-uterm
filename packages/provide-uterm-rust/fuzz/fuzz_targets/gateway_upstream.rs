// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! What an upstream sends as text, and where its redirects lead: no panic, and
//! never to another origin.
//!
//! The first byte picks the encoding; messages are separated by newlines.

#![no_main]

use libfuzzer_sys::fuzz_target;
use provide_uterm::gateway::{apply_redirect, TextEncoding, UpstreamDecoder, UpstreamEvent};

const ORIGIN: &str = "wss://host.example:8443";

fn redirect(path: &str) {
    if let Some(url) = apply_redirect(&format!("{ORIGIN}/ws?x=1"), path) {
        let rest = url.strip_prefix(ORIGIN).expect("same origin");
        assert_eq!(rest, path);
        assert!(!path.contains(char::is_control));
        // It can be followed from there.
        assert_eq!(apply_redirect(&url, path).as_deref(), Some(&*url));
    }
}

fuzz_target!(|data: &[u8]| {
    let [encoding, text @ ..] = data else {
        return;
    };
    let encoding = match encoding % 3 {
        0 => TextEncoding::Latin1,
        1 => TextEncoding::Cp437,
        _ => TextEncoding::Utf8,
    };
    let text = String::from_utf8_lossy(text);
    redirect(&text);
    let mut decoder = UpstreamDecoder::new(encoding);
    for message in text.split('\n') {
        for event in decoder.feed(message).unwrap_or_default() {
            match event {
                UpstreamEvent::Redirect(path) => redirect(&path),
                UpstreamEvent::Token(token) => assert!(!token.token().is_empty()),
                _ => {}
            }
        }
    }
});
