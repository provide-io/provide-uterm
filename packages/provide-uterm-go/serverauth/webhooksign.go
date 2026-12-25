//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package serverauth

import (
	"crypto/hmac"
	"crypto/sha256"
	"encoding/hex"
	"math"
	"strconv"
	"strings"
)

// DefaultMaxAgeS ports webhook_signing._DEFAULT_MAX_AGE_S.
const DefaultMaxAgeS = 300.0

// BuildWebhookSignature ports webhook_signing.build_webhook_signature: returns
// "sha256=<hex>" of HMAC-SHA256 over (timestamp + "." + body), keyed by secret.
// Byte-for-byte compatible with the Python signer.
func BuildWebhookSignature(secret string, body []byte, timestamp string) string {
	signed := make([]byte, 0, len(timestamp)+1+len(body))
	signed = append(signed, timestamp...)
	signed = append(signed, '.')
	signed = append(signed, body...)
	mac := hmac.New(sha256.New, []byte(secret))
	mac.Write(signed)
	return "sha256=" + hex.EncodeToString(mac.Sum(nil))
}

// VerifyWebhookSignature ports webhook_signing.verify_webhook_signature:
// verify X-Uterm-Signature over ts.body and that the timestamp is fresh. Fails
// closed when the secret is empty (an empty-key HMAC is forgeable). now == nil
// uses the wall clock.
func VerifyWebhookSignature(secret string, body []byte, signatureHeader, timestampHeader string, maxAgeS float64, now *float64) bool {
	if strings.TrimSpace(secret) == "" {
		return false
	}
	if signatureHeader == "" || timestampHeader == "" {
		return false
	}
	tsVal, err := strconv.ParseFloat(timestampHeader, 64)
	// NaN compares false with everything, so it would pass the window below at
	// any age and make a captured request replayable forever.
	if err != nil || math.IsNaN(tsVal) || math.IsInf(tsVal, 0) {
		return false
	}
	current := wallClock()
	if now != nil {
		current = *now
	}
	if math.Abs(current-tsVal) > maxAgeS {
		return false
	}
	expected := signatureDigest(BuildWebhookSignature(secret, body, timestampHeader))
	return hmac.Equal([]byte(signatureDigest(signatureHeader)), []byte(expected))
}

// signatureDigest is what a signature header says, however it is spelled: the
// prefix may be missing or in capitals, and there may be blanks around both.
func signatureDigest(header string) string {
	const prefix = "sha256="
	digest := strings.TrimSpace(header)
	if len(digest) >= len(prefix) && strings.EqualFold(digest[:len(prefix)], prefix) {
		digest = strings.TrimSpace(digest[len(prefix):])
	}
	return digest
}
