// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Classic VNC authentication: the password, as a DES key, encrypts the
//! server's challenge.

use des::cipher::{generic_array::GenericArray, BlockEncrypt, KeyInit};
use des::Des;
use zeroize::Zeroizing;

/// A console password. RFB uses its first eight bytes and ignores the rest.
/// Wiped from memory on drop, and never shown by `Debug`.
#[derive(Clone)]
pub struct VncPassword {
    /// The DES key: each password byte with its bits reversed, zero-padded.
    key: Zeroizing<[u8; 8]>,
}

impl std::fmt::Debug for VncPassword {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("VncPassword(<redacted>)")
    }
}

impl VncPassword {
    /// The key for `password`.
    #[must_use]
    pub fn new(password: &[u8]) -> Self {
        let mut key = Zeroizing::new([0; 8]);
        for (slot, byte) in key.iter_mut().zip(password) {
            *slot = byte.reverse_bits();
        }
        Self { key }
    }

    /// The answer to a server's challenge.
    pub(super) fn respond(&self, mut challenge: [u8; 16]) -> [u8; 16] {
        let cipher = Des::new(GenericArray::from_slice(&*self.key));
        for block in challenge.as_chunks_mut::<8>().0 {
            cipher.encrypt_block(GenericArray::from_mut_slice(block));
        }
        challenge
    }
}
