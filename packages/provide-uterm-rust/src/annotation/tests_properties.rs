// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Property tests: no panic, determinism, masking and chunking.

use proptest::prelude::*;

use super::*;

const KEY: &str = "AKIA0123456789AB";

proptest! {
    #[test]
    fn scan_never_panics_and_is_deterministic(text in any::<String>(), seq in any::<i64>()) {
        let d = PatternDetector::default();
        let first = d.scan("read", &text, seq).unwrap();
        prop_assert_eq!(&first, &d.scan("read", &text, seq).unwrap());
        prop_assert!(first.1 <= text.chars().count());
    }

    #[test]
    fn a_secret_never_reaches_a_description_or_survives_masking(
        before in "[ -~]{0,40}", after in "[ -~]{0,40}", tail in "[0-9A-Z]{12}",
    ) {
        let key = format!("AKIA{tail}");
        let text = format!("sudo curl {before} {key} {after} https://x");
        prop_assert!(!mask_secrets(&text).contains(&key));
        for ann in PatternDetector::default().detect("send", &text, 1).unwrap() {
            prop_assert!(!ann.description.contains(&key));
        }
    }

    #[test]
    fn a_split_key_is_reported_exactly_once(
        before in "[ .]{0,30}", after in "[ .]{0,30}", cut in 0usize..80,
    ) {
        let text = format!("{before}{KEY}{after}");
        let cut = cut.min(text.len());
        let (a, b) = text.split_at(cut);
        let mut s = StreamingDetector::new(PatternDetector::default(), 0).unwrap();
        let mut found = s.detect("send", a, 1).unwrap();
        found.extend(s.detect("send", b, 2).unwrap());
        prop_assert_eq!(found.len(), 1);
    }

    #[test]
    fn streaming_never_panics(chunks in prop::collection::vec(any::<String>(), 0..8), carry in 0usize..64) {
        let mut s = StreamingDetector::new(PatternDetector::default(), carry).unwrap();
        for (seq, chunk) in (0i64..).zip(&chunks) {
            s.detect("read", chunk, seq).unwrap();
        }
    }

    #[test]
    fn arbitrary_patterns_and_templates_never_panic(
        pattern in any::<String>(), template in any::<String>(), text in any::<String>(),
    ) {
        if let Ok(pattern) = compile_pattern(&pattern) {
            let rule = DetectionRule {
                rule_id: "r".into(),
                label: "l".into(),
                pattern,
                severity: "info".into(),
                description_template: template,
                event_types: event_types(&["read"]),
                category: "c".into(),
            };
            let _ = PatternDetector::new(vec![rule]).detect("read", &text, 0);
        }
    }
}
