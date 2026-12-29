//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

// Package auth names SSH keys. Port of provide.uterm.auth. A fingerprint is no identity:
// whom a key stands for is said by the server that it is registered with.
package auth

import (
	"crypto/sha256"
	"encoding/base64"
	"errors"
	"fmt"
	"strings"
)

// FingerprintFromOpenSSHBlob computes an OpenSSH-style SHA256 fingerprint
// from raw key bytes. It accepts either the binary SSH wire format or the
// text form starting with "ssh-"/"ecdsa-"/"sk-", and returns a string like
// "SHA256:1234…" matching ssh-keygen -lf output.
func FingerprintFromOpenSSHBlob(blob []byte) (string, error) {
	binary, err := coerceToBinaryPubkey(blob)
	if err != nil {
		return "", err
	}
	digest := sha256.Sum256(binary)
	b64 := strings.TrimRight(base64.StdEncoding.EncodeToString(digest[:]), "=")
	return "SHA256:" + b64, nil
}

var textKeyPrefixes = []string{"ssh-", "ecdsa-", "sk-ssh-", "sk-ecdsa-"}

func hasKeytypePrefix(s string) bool {
	for _, prefix := range textKeyPrefixes {
		if strings.HasPrefix(s, prefix) {
			return true
		}
	}
	return false
}

// coerceToBinaryPubkey extracts the base64-decoded SSH wire-format bytes
// from blob, handling both the OpenSSH text form ("ssh-ed25519 AAAAC3…") and
// raw wire bytes (passed through unchanged).
func coerceToBinaryPubkey(blob []byte) ([]byte, error) {
	stripped := strings.TrimSpace(string(blob))
	if hasKeytypePrefix(stripped) {
		parts := strings.Fields(stripped)
		if len(parts) < 2 {
			return nil, errors.New("malformed OpenSSH public key line")
		}
		decoded, err := base64.StdEncoding.Strict().DecodeString(parts[1])
		if err != nil {
			return nil, fmt.Errorf("invalid base64 in public key: %w", err)
		}
		return decoded, nil
	}
	return blob, nil // every byte of which counts
}
