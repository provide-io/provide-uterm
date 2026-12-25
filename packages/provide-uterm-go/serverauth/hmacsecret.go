//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package serverauth

import (
	"crypto/x509"
	"errors"
	"regexp"
)

var errPublicHMACSecret = errors.New( // pragma: allowlist secret
	"the specified key is an asymmetric key or x509 certificate and should not be used as an HMAC secret")

var (
	// pemBlock is the start of an armoured key or certificate, in the spellings
	// that key loaders accept, wherever it is in the text.
	pemBlock = regexp.MustCompile(`----[- ]BEGIN `)
	// sshKey is the start of an OpenSSH public key: the name of its type.
	sshKey = regexp.MustCompile(`^\s*(ssh-(rsa|dss|ed25519)|ecdsa-sha2-nistp|sk-(ssh|ecdsa)-)`)
	// jsonWebKey is JSON with the member that every JSON Web Key has.
	jsonWebKey = regexp.MustCompile(`(?s)^\s*[{\[].*"kty"\s*:`)
)

// isAsymmetricKey reports whether text is a public or private key or a
// certificate, as opposed to a shared secret. Port of the checks in PyJWT's
// HMACAlgorithm.prepare_key.
func isAsymmetricKey(text string) bool {
	if pemBlock.MatchString(text) || sshKey.MatchString(text) || jsonWebKey.MatchString(text) {
		return true
	}
	der := []byte(text)
	_, pkix := x509.ParsePKIXPublicKey(der)
	_, pkcs1 := x509.ParsePKCS1PublicKey(der)
	_, cert := x509.ParseCertificate(der)
	return pkix == nil || pkcs1 == nil || cert == nil
}

// hmacSecret returns the secret that HMAC tokens are verified with. A key of
// another kind is none: whoever has a public key could sign with its text.
func hmacSecret(text string) ([]byte, error) {
	if isAsymmetricKey(text) {
		return nil, errPublicHMACSecret
	}
	return []byte(text), nil
}
