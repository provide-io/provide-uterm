// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Properties of the IAC and escape consumers.

use std::io::{self, Cursor, Read};

use proptest::prelude::*;
use provide_uterm::filters::{consume_escape, consume_iac};

/// Hands out one byte per call.
struct Trickle<'a>(&'a [u8]);

impl Read for Trickle<'_> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let n = buf.len().min(1);
        self.0.read(&mut buf[..n])
    }
}

proptest! {
    #[test]
    fn chunking_does_not_change_what_is_consumed(
        data in proptest::collection::vec(any::<u8>(), 0..256),
    ) {
        for consume in [
            (|r: &mut dyn Read| consume_iac(r)) as fn(&mut dyn Read) -> io::Result<()>,
            |r: &mut dyn Read| consume_escape(r),
        ] {
            let mut whole = Cursor::new(data.as_slice());
            prop_assert!(consume(&mut whole).is_ok());
            let mut trickled = Trickle(&data);
            prop_assert!(consume(&mut trickled).is_ok());
            prop_assert_eq!(data.len() - trickled.0.len(), usize::try_from(whole.position()).unwrap());
        }
    }
}
