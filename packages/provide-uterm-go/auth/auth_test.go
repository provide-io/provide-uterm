//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package auth

import (
	"encoding/base64"
	"testing"
)

const (
	testKey = "ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIGJqWnLIvyDCzhpV1t2AggNKS3gDthWDiSpVLGSAzvHf"
	// Golden from Python fingerprint_from_openssh_blob(testKey).
	testFP = "SHA256:XqZpweMybaBjjjuoJQw5diErbEVG6s7OKwsUQseFXWg"
)

func TestFingerprintFromOpenSSHBlobTextForm(t *testing.T) {
	got, err := FingerprintFromOpenSSHBlob([]byte(testKey))
	if err != nil || got != testFP {
		t.Fatalf("got %q err %v", got, err)
	}
	// With comment and surrounding whitespace.
	got, err = FingerprintFromOpenSSHBlob([]byte("  " + testKey + " alice@laptop\n"))
	if err != nil || got != testFP {
		t.Fatalf("got %q err %v", got, err)
	}
}

func TestFingerprintFromOpenSSHBlobBinaryForm(t *testing.T) {
	payload := testKey[len("ssh-ed25519 "):]
	binary, err := base64.StdEncoding.DecodeString(payload)
	if err != nil {
		t.Fatal(err)
	}
	got, err := FingerprintFromOpenSSHBlob(binary)
	if err != nil || got != testFP {
		t.Fatalf("got %q err %v", got, err)
	}
}

func TestFingerprintErrors(t *testing.T) {
	if _, err := FingerprintFromOpenSSHBlob([]byte("ssh-ed25519")); err == nil {
		t.Fatal("expected malformed-line error")
	}
	if _, err := FingerprintFromOpenSSHBlob([]byte("ssh-ed25519 !!!notb64")); err == nil {
		t.Fatal("expected base64 error")
	}
	// Excess padding is rejected, matching Python validate=True.
	if _, err := FingerprintFromOpenSSHBlob([]byte("ssh-rsa AAAB=")); err == nil {
		t.Fatal("expected padding error")
	}
}
