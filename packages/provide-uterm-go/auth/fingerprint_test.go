//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package auth

import (
	"crypto/sha256"
	"encoding/base64"
	"testing"
)

// Every byte of a key in the wire format is part of it: one Ed25519 key in 43 ends in
// a byte that reads as space.
func TestABinaryKeyKeepsAByteThatReadsAsSpace(t *testing.T) {
	for _, edge := range " \t\n\r\v\f" {
		key := "\x00\x00\x00\x0bssh-ed25519\x00\x00\x00\x20" + string(make([]byte, 31)) + string(edge)
		for _, blob := range []string{key, string(edge) + key} {
			digest := sha256.Sum256([]byte(blob))
			want := "SHA256:" + base64.RawStdEncoding.EncodeToString(digest[:])
			if got, err := FingerprintFromOpenSSHBlob([]byte(blob)); err != nil || got != want {
				t.Errorf("%q: %s, %v; want %s", edge, got, err, want)
			}
		}
		asBinary, _ := FingerprintFromOpenSSHBlob([]byte(key))
		text := " ssh-ed25519 " + base64.StdEncoding.EncodeToString([]byte(key)) + " alice\n"
		if asText, err := FingerprintFromOpenSSHBlob([]byte(text)); err != nil || asText != asBinary {
			t.Errorf("%q: the text names %s, %v; the key is %s", edge, asText, err, asBinary)
		}
	}
}
