// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Properties of the session data types.

use proptest::prelude::*;
use provide_uterm::session::{Cursor, InputType, PromptDetection, Snapshot};

proptest! {
    #[test]
    fn snapshots_round_trip(
        screen in any::<String>(),
        (x, y) in any::<(i64, i64)>(),
        prompt_id in prop::option::of(any::<String>()),
    ) {
        let snapshot = Snapshot {
            screen,
            cursor: Cursor { x, y },
            prompt_detected: prompt_id.map(|prompt_id| PromptDetection {
                prompt_id,
                ..PromptDetection::default()
            }),
            ..Snapshot::default()
        };
        let text = serde_json::to_string(&snapshot).unwrap();
        prop_assert_eq!(serde_json::from_str::<Snapshot>(&text).unwrap(), snapshot);
    }

    #[test]
    fn unknown_input_types_are_multi_key(name in any::<String>()) {
        let known = name == "single_key" || name == "any_key";
        prop_assert_eq!(InputType::from(name.as_str()) == InputType::MultiKey, !known);
    }
}
