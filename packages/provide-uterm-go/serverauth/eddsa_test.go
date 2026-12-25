//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package serverauth

import (
	"crypto"
	"crypto/ecdsa"
	"crypto/ed25519"
	"crypto/elliptic"
	"crypto/rand"
	"crypto/x509"
	"encoding/base64"
	"encoding/json"
	"encoding/pem"
	"net/http"
	"net/http/httptest"
	"testing"
	"time"

	jwt "github.com/golang-jwt/jwt/v5"
	"golang.org/x/crypto/ssh"
)

// signed is a good token signed by key, which the key set calls kid.
func signed(t *testing.T, method jwt.SigningMethod, key crypto.Signer, kid string) string {
	t.Helper()
	now := time.Now().Unix()
	token := jwt.NewWithClaims(method, jwt.MapClaims{
		"sub": "alice", "iss": "provide-uterm", "aud": "provide-uterm-server", "iat": now, "exp": now + 600,
	})
	token.Header["kid"] = kid
	text, err := token.SignedString(key)
	if err != nil {
		t.Fatal(err)
	}
	return text
}

func ed25519Key(t *testing.T) ed25519.PrivateKey {
	t.Helper()
	_, key, err := ed25519.GenerateKey(rand.Reader)
	if err != nil {
		t.Fatal(err)
	}
	return key
}

// An Ed25519 key verifies EdDSA, as PEM or as an OpenSSH key, and only where
// that algorithm is allowed.
func TestEdDSA(t *testing.T) {
	key, other := ed25519Key(t), ed25519Key(t)
	der, err := x509.MarshalPKIXPublicKey(key.Public())
	if err != nil {
		t.Fatal(err)
	}
	line, err := ssh.NewPublicKey(key.Public())
	if err != nil {
		t.Fatal(err)
	}
	for form, text := range map[string]string{
		"PEM":     string(pem.EncodeToMemory(&pem.Block{Type: "PUBLIC KEY", Bytes: der})),
		"OpenSSH": string(ssh.MarshalAuthorizedKey(line)),
	} {
		for _, row := range []struct {
			algorithms []string
			token      string
			accepted   bool
		}{
			{[]string{"EdDSA"}, signed(t, jwt.SigningMethodEdDSA, key, ""), true},
			{[]string{"RS256", "EdDSA"}, signed(t, jwt.SigningMethodEdDSA, key, ""), true},
			{[]string{"EdDSA"}, signed(t, jwt.SigningMethodEdDSA, other, ""), false},
			{[]string{"RS256"}, signed(t, jwt.SigningMethodEdDSA, key, ""), false},
			{[]string{"EdDSA", "HS256"}, forge(t, jwt.SigningMethodHS256, text), false},
		} {
			auth := jwtAuthConfig()
			auth.JWTPublicKeyPEM, auth.JWTAlgorithms = &text, row.algorithms
			if _, err := NewLocalIdentityProvider(auth, nil).PrincipalFromJWTToken(row.token); (err == nil) != row.accepted {
				t.Errorf("%s, %v: %v, want accepted %t", form, row.algorithms, err, row.accepted)
			}
		}
	}
}

// Every kind of key a set may publish verifies its own kind of signature.
func TestAKeySetOfEveryKind(t *testing.T) {
	encode := base64.RawURLEncoding.EncodeToString
	ed, rsa := ed25519Key(t), rsaKey(t)
	keys := []map[string]any{{"kty": "OKP", "crv": "Ed25519", "kid": "ed", "x": encode(ed.Public().(ed25519.PublicKey))}}
	tokens := map[string]string{"ed": signed(t, jwt.SigningMethodEdDSA, ed, "ed")}
	for _, curve := range []struct {
		name   string
		curve  elliptic.Curve
		method jwt.SigningMethod
	}{
		{"P-256", elliptic.P256(), jwt.SigningMethodES256},
		{"P-384", elliptic.P384(), jwt.SigningMethodES384},
		{"P-521", elliptic.P521(), jwt.SigningMethodES512},
	} {
		key, err := ecdsa.GenerateKey(curve.curve, rand.Reader)
		if err != nil {
			t.Fatal(err)
		}
		point, err := key.PublicKey.Bytes()
		if err != nil {
			t.Fatal(err)
		}
		half := len(point) / 2
		keys = append(keys, map[string]any{
			"kty": "EC", "crv": curve.name, "kid": curve.name, "x": encode(point[1 : 1+half]), "y": encode(point[1+half:]),
		})
		tokens[curve.name] = signed(t, curve.method, key, curve.name)
		tokens["another kind of key for "+curve.name] = signed(t, jwt.SigningMethodRS256, rsa, curve.name)
	}
	server := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, _ *http.Request) {
		_ = json.NewEncoder(w).Encode(map[string]any{"keys": keys})
	}))
	t.Cleanup(server.Close)
	resetJWKSCache()
	t.Cleanup(resetJWKSCache)
	auth := jwtAuthConfig()
	auth.JWTJWKSURL, auth.JWTAlgorithms = &server.URL, []string{"EdDSA", "ES256", "ES384", "ES512", "RS256"}
	for name, token := range tokens {
		_, err := NewLocalIdentityProvider(auth, nil).PrincipalFromJWTToken(token)
		if wanted := len(name) <= 5; (err == nil) != wanted {
			t.Errorf("%s: %v, want accepted %t", name, err, wanted)
		}
	}
}
