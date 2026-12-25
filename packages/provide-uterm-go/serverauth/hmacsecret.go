//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package serverauth

import (
	"crypto/x509"
	"encoding/pem"
	"errors"
	"regexp"
	"strings"

	"golang.org/x/crypto/ssh"
)

var errNoPublicKey = errors.New("auth.jwt_public_key_pem holds no public key: want PEM or an OpenSSH key, no certificate")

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

// publicKey returns the key in text, as PEM or as a line of an authorized_keys
// file. The algorithm that verifies with it refuses a key of another kind. A
// certificate is none: nothing here would judge who issued it, or when it ends.
func publicKey(text string) (any, error) {
	trimmed := strings.TrimSpace(text)
	// The reference reads an OpenSSH key only from the start of the text.
	if line, _, _, _, err := ssh.ParseAuthorizedKey([]byte(text)); err == nil && strings.HasPrefix(text, trimmed) {
		if key, ok := line.(ssh.CryptoPublicKey); ok {
			return key.CryptoPublicKey(), nil
		}
	}
	block, _ := pem.Decode([]byte(trimmed))
	if block == nil {
		return nil, errNoPublicKey
	}
	if key, err := x509.ParsePKIXPublicKey(block.Bytes); err == nil {
		return key, nil
	}
	if key, err := x509.ParsePKCS1PublicKey(block.Bytes); err == nil {
		return key, nil
	}
	return nil, errNoPublicKey
}
