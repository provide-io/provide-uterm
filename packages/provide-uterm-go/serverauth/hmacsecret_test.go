//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package serverauth

import (
	"crypto/rand"
	"crypto/rsa"
	"crypto/x509"
	"crypto/x509/pkix"
	"encoding/base64"
	"encoding/binary"
	"encoding/json"
	"encoding/pem"
	"math/big"
	"net/http"
	"net/http/httptest"
	"strings"
	"testing"
	"time"

	jwt "github.com/golang-jwt/jwt/v5"

	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/serverconfig"
)

// forge signs what an attacker would ask for, with secret as the HMAC key.
func forge(t *testing.T, method jwt.SigningMethod, secret string) string {
	t.Helper()
	now := time.Now().Unix()
	token, err := jwt.NewWithClaims(method, jwt.MapClaims{
		"sub": "mallory", "roles": []string{"admin"}, "iss": "provide-uterm",
		"aud": "provide-uterm-server", "iat": now, "exp": now + 600,
	}).SignedString([]byte(secret))
	if err != nil {
		t.Fatal(err)
	}
	return token
}

func rsaKey(t *testing.T) *rsa.PrivateKey {
	t.Helper()
	key, err := rsa.GenerateKey(rand.Reader, 2048)
	if err != nil {
		t.Fatal(err)
	}
	return key
}

// certificate returns a self-signed certificate of key, as DER.
func certificate(t *testing.T, key *rsa.PrivateKey) []byte {
	t.Helper()
	template := &x509.Certificate{SerialNumber: big.NewInt(1), Subject: pkix.Name{CommonName: "idp"}}
	der, err := x509.CreateCertificate(rand.Reader, template, template, &key.PublicKey, key)
	if err != nil {
		t.Fatal(err)
	}
	return der
}

// sshRSA returns key as a line of an authorized_keys file.
func sshRSA(key *rsa.PublicKey) string {
	var blob []byte
	for _, field := range [][]byte{[]byte("ssh-rsa"), big.NewInt(int64(key.E)).Bytes(), append([]byte{0}, key.N.Bytes()...)} {
		blob = append(binary.BigEndian.AppendUint32(blob, uint32(len(field))), field...) //nolint:gosec // a key's field is short
	}
	return "ssh-rsa " + base64.StdEncoding.EncodeToString(blob) + " idp"
}

// Whoever has a public key could sign a token with its text, so no public key
// is ever an HMAC secret, whatever algorithms are allowed.
func TestAPublicKeyIsNoHMACSecret(t *testing.T) {
	key := rsaKey(t)
	pkix, err := x509.MarshalPKIXPublicKey(&key.PublicKey)
	if err != nil {
		t.Fatal(err)
	}
	cert := certificate(t, key)
	public := rsPublicPEM(t, &key.PublicKey)
	jwk := `{"kty":"RSA","n":"` + base64.RawURLEncoding.EncodeToString(key.N.Bytes()) + `","e":"AQAB"}`
	material := map[string]string{
		"a PEM public key":        public,
		"with leading whitespace": " \n\t" + public,
		"after a comment":         "# our identity provider\n" + public,
		"with spaced dashes":      strings.ReplaceAll(public, "-----", "---- "),
		"a PKCS #1 public key":    string(pem.EncodeToMemory(&pem.Block{Type: "RSA PUBLIC KEY", Bytes: x509.MarshalPKCS1PublicKey(&key.PublicKey)})),
		"a PEM certificate":       string(pem.EncodeToMemory(&pem.Block{Type: "CERTIFICATE", Bytes: cert})),
		"a DER certificate":       string(cert),
		"a DER public key":        string(pkix),
		"a DER PKCS #1 key":       string(x509.MarshalPKCS1PublicKey(&key.PublicKey)),
		"an ssh-rsa key":          sshRSA(&key.PublicKey),
		"an indented ssh-rsa key": "  " + sshRSA(&key.PublicKey),
		"an ssh-ed25519 key":      "ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIA idp",
		"an ecdsa key":            "ecdsa-sha2-nistp256 AAAAE2VjZHNhLXNoYTItbmlzdHAyNTY= idp",
		"a hardware key":          "sk-ssh-ed25519@openssh.com AAAAGnNrLXNzaC1lZDI1NTE5QG9wZW5zc2guY29t idp",
		"a JWK":                   jwk,
		"a JWK set":               ` {"keys": [` + jwk + `]}`,
		"a list of JWKs":          `[` + jwk + `]`,
	}
	methods := []jwt.SigningMethod{jwt.SigningMethodHS256, jwt.SigningMethodHS384, jwt.SigningMethodHS512}
	lists := map[string][]string{
		"the default": serverconfig.DefaultServerConfig().Auth.JWTAlgorithms,
		"HMAC":        {"HS256", "HS384", "HS512"},
		"mixed":       {"RS256", "HS256", "HS384", "HS512"},
	}
	for name, text := range material {
		for listed, algorithms := range lists {
			auth := jwtAuthConfig()
			auth.JWTPublicKeyPEM, auth.JWTAlgorithms = &text, algorithms
			for _, method := range methods {
				if p, err := NewLocalIdentityProvider(auth, nil).PrincipalFromJWTToken(forge(t, method, text)); err == nil {
					t.Errorf("%s, %s, %s: a forged token made %s %v", name, listed, method.Alg(), p.SubjectID, p.Roles.Sorted())
				}
			}
		}
	}
}

// What the refusal must leave alone.
func TestGenuineKeysStillVerify(t *testing.T) {
	key := rsaKey(t)
	public := rsPublicPEM(t, &key.PublicKey)
	cert := string(pem.EncodeToMemory(&pem.Block{Type: "CERTIFICATE", Bytes: certificate(t, key)}))
	signed := signRS256(t, key, "")
	for _, secret := range []string{testKey, "ssh-is-not-the-name-of-a-key-type", `{"only": "looks like JSON"}`} { // pragma: allowlist secret
		for _, method := range []jwt.SigningMethod{jwt.SigningMethodHS256, jwt.SigningMethodHS384, jwt.SigningMethodHS512} {
			auth := jwtAuthConfig()
			auth.JWTPublicKeyPEM, auth.JWTAlgorithms = &secret, []string{"HS256", "HS384", "HS512"}
			if _, err := NewLocalIdentityProvider(auth, nil).PrincipalFromJWTToken(forge(t, method, secret)); err != nil {
				t.Errorf("%s with %q: %v", method.Alg(), secret, err)
			}
		}
	}
	for name, text := range map[string]string{"a public key": public, "a certificate": cert} {
		for _, algorithms := range [][]string{{"RS256"}, {"RS256", "HS256"}} {
			auth := jwtAuthConfig()
			auth.JWTPublicKeyPEM, auth.JWTAlgorithms = &text, algorithms
			if _, err := NewLocalIdentityProvider(auth, nil).PrincipalFromJWTToken(signed); err != nil {
				t.Errorf("RS256 with %s, %v: %v", name, algorithms, err)
			}
		}
	}
}

// An algorithm this port has no kind of key for verifies nothing.
func TestAnUnknownAlgorithmFamilyHasNoKey(t *testing.T) {
	provider := NewLocalIdentityProvider(jwtAuthConfig(), nil)
	for _, method := range []jwt.SigningMethod{jwt.SigningMethodEdDSA, jwt.SigningMethodNone} {
		if key, err := provider.jwtKeyFunc(&jwt.Token{Method: method}); err == nil {
			t.Errorf("%s: %T", method.Alg(), key)
		}
	}
}

// A published key set verifies only what its keys are for: an RSA key no HMAC,
// and a shared secret, which has no business being published, nothing at all.
func TestAKeySetVerifiesOnlyWithItsOwnKindOfKey(t *testing.T) {
	key := rsaKey(t)
	n := base64.RawURLEncoding.EncodeToString(key.N.Bytes())
	secret := strings.Repeat("s", 32)
	rsaJWK := map[string]string{"kty": "RSA", "kid": "r", "n": n, "e": "AQAB"}
	octJWK := map[string]string{"kty": "oct", "kid": "o", "k": base64.RawURLEncoding.EncodeToString([]byte(secret))}
	server := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		keys := []any{rsaJWK, octJWK}
		if r.URL.Path == "/oct" {
			keys = keys[1:]
		}
		_ = json.NewEncoder(w).Encode(map[string]any{"keys": keys})
	}))
	t.Cleanup(server.Close)
	resetJWKSCache()
	t.Cleanup(resetJWKSCache)
	all := []string{"RS256", "PS256", "ES256", "HS256", "HS384", "HS512"}
	provider := func(path string) *LocalIdentityProvider {
		auth, url := jwtAuthConfig(), server.URL+path
		auth.JWTPublicKeyPEM, auth.JWTJWKSURL, auth.JWTAlgorithms = nil, &url, all
		return NewLocalIdentityProvider(auth, nil)
	}
	if _, err := provider("/both").PrincipalFromJWTToken(signRS256(t, key, "r")); err != nil {
		t.Errorf("a genuine token: %v", err)
	}
	pkix, err := x509.MarshalPKIXPublicKey(&key.PublicKey)
	if err != nil {
		t.Fatal(err)
	}
	for _, path := range []string{"/both", "/oct"} {
		for _, material := range []string{secret, n, string(key.N.Bytes()), string(pkix), rsPublicPEM(t, &key.PublicKey)} {
			if p, err := provider(path).PrincipalFromJWTToken(forge(t, jwt.SigningMethodHS256, material)); err == nil {
				t.Errorf("%s: a forged token made %s", path, p.SubjectID)
			}
		}
		if path == "/oct" {
			if _, err := provider(path).PrincipalFromJWTToken(signRS256(t, key, "o")); err == nil {
				t.Error("a shared secret verified an RS256 token")
			}
		}
	}
}
