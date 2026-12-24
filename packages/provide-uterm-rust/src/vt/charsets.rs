// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Character set selection, mirroring `pyte.charsets.MAPS`.

use super::charset_tables::{IBMPC, LAT1, VAX42, VT100};

/// A character set a G0/G1 slot can hold.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Charset {
    /// Latin-1 (`B`).
    Latin1,
    /// VT100 special graphics (`0`).
    Vt100,
    /// IBM codepage 437 (`U`).
    IbmPc,
    /// VAX42 (`V`).
    Vax42,
}

impl Charset {
    /// The set a designator code selects, if it names one.
    pub(super) fn from_code(code: &str) -> Option<Self> {
        match code {
            "B" => Some(Self::Latin1),
            "0" => Some(Self::Vt100),
            "U" => Some(Self::IbmPc),
            "V" => Some(Self::Vax42),
            _ => None,
        }
    }

    /// The designator code this set is selected by.
    pub(super) fn code(self) -> &'static str {
        match self {
            Self::Latin1 => "B",
            Self::Vt100 => "0",
            Self::IbmPc => "U",
            Self::Vax42 => "V",
        }
    }

    pub(super) fn table(self) -> &'static [u16; 256] {
        match self {
            Self::Latin1 => &LAT1,
            Self::Vt100 => &VT100,
            Self::IbmPc => &IBMPC,
            Self::Vax42 => &VAX42,
        }
    }

    /// Translates a character below 256; others pass through, as with
    /// Python's `str.translate` over a 256-entry table.
    pub(super) fn translate(self, c: char) -> char {
        self.table()
            .get(c as usize)
            .and_then(|&mapped| char::from_u32(u32::from(mapped)))
            .unwrap_or(c)
    }
}
