//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package serverauth

import (
	"context"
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
				if p, err := NewLocalIdentityProvider(auth, nil, nil).PrincipalFromJWTToken(forge(t, method, text)); err == nil {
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
	for _, secret := range []string{testKey, "ssh-is-not-the-name-of-a-key-type", `{"only": "looks like JSON"}`} { // pragma: allowlist secret
		for _, method := range []jwt.SigningMethod{jwt.SigningMethodHS256, jwt.SigningMethodHS384, jwt.SigningMethodHS512} {
			auth := jwtAuthConfig()
			auth.JWTPublicKeyPEM, auth.JWTAlgorithms = &secret, []string{"HS256", "HS384", "HS512"}
			if _, err := NewLocalIdentityProvider(auth, nil, nil).PrincipalFromJWTToken(forge(t, method, secret)); err != nil {
				t.Errorf("%s with %q: %v", method.Alg(), secret, err)
			}
		}
	}
	for _, algorithms := range [][]string{{"RS256"}, {"RS256", "HS256"}} {
		auth := jwtAuthConfig()
		auth.JWTPublicKeyPEM, auth.JWTAlgorithms = &public, algorithms
		if _, err := NewLocalIdentityProvider(auth, nil, nil).PrincipalFromJWTToken(signRS256(t, key, "")); err != nil {
			t.Errorf("RS256, %v: %v", algorithms, err)
		}
	}
}

// A public key is found in every form it is written in, and only a public key.
func TestThePublicKeyIsFound(t *testing.T) {
	key := rsaKey(t)
	pkcs1 := &pem.Block{Type: "RSA PUBLIC KEY", Bytes: x509.MarshalPKCS1PublicKey(&key.PublicKey)}
	for name, text := range map[string]string{
		"PEM": rsPublicPEM(t, &key.PublicKey), "PKCS #1": string(pem.EncodeToMemory(pkcs1)), "OpenSSH": sshRSA(&key.PublicKey),
	} {
		if got, err := publicKey(text); err != nil || !key.PublicKey.Equal(got) {
			t.Errorf("%s: %v, %v", name, got, err)
		}
	}
	for name, text := range map[string]string{
		"a secret":      testKey,
		"a certificate": string(pem.EncodeToMemory(&pem.Block{Type: "CERTIFICATE", Bytes: certificate(t, key)})),
	} {
		if got, err := publicKey(text); err == nil {
			t.Errorf("%s: %T", name, got)
		}
	}
}

func TestAKeySetsUnusableKeysAreSkipped(t *testing.T) {
	for _, key := range []jwkKey{
		{Kty: "oct"}, {Kty: "oct", K: "?"}, {Kty: "EC", Crv: "P-256"}, {Kty: "EC", Crv: "P-256", X: "?"},
		{Kty: "EC", Crv: "secp256k1"}, {Kty: "OKP", Crv: "Ed25519", X: "AAAA"}, {Kty: "OKP", Crv: "X25519"}, {Kty: "LMS"},
		{Kty: "oct", K: "c2VjcmV0", Alg: "RS256"}, {Kty: "oct", K: "c2VjcmV0", Alg: 5.0}, {Kty: "oct", K: "c2VjcmV0", Alg: "none"},
	} {
		if got, err := key.key(); err == nil {
			t.Errorf("%+v: %v", key, got)
		}
	}
}

// keyCase is a row of the corpus: a token that says mallory is an admin.
type keyCase struct {
	Key, Kid, Signed, Token, Outcome, Startup string
	With                                      *string
	Algorithms                                []string
}

// auth is the configuration of a row, whose null algorithms are the default.
func (c keyCase) auth() *serverconfig.AuthConfig {
	auth := &serverconfig.DefaultServerConfig().Auth
	worker := strings.Repeat("w", 32)
	auth.Mode, auth.WorkerBearerToken = "jwt", &worker
	if c.Algorithms != nil {
		auth.JWTAlgorithms = c.Algorithms
	}
	return auth
}

func (c keyCase) replay(t *testing.T, auth *serverconfig.AuthConfig, now int64) {
	t.Helper()
	provider := NewLocalIdentityProvider(auth, nil, nil)
	provider.now = func() time.Time { return time.Unix(now, 0) }
	_, err := provider.PrincipalFromJWTToken(c.Token)
	if (err == nil) != (c.Outcome == "accepted") {
		with := ""
		if c.With != nil {
			with = " with " + *c.With
		}
		t.Errorf("key %q, algorithms %v, signed %s%s: %v, want it %s", c.Key+c.Kid, c.Algorithms, c.Signed, with, err, c.Outcome)
	}
}

// TestJWTKeyConfusionCorpus: what anybody can sign with a public key's text
// makes nobody, and a server with such a pairing does not start.
func TestJWTKeyConfusionCorpus(t *testing.T) {
	var corpus struct {
		Keys  map[string]string
		Now   int64
		Cases []keyCase
	}
	securityCorpus(t, "jwt_key_confusion", &corpus)
	if len(corpus.Cases) == 0 {
		t.Fatal("no rows")
	}
	for _, row := range corpus.Cases {
		auth, key := row.auth(), corpus.Keys[row.Key]
		auth.JWTPublicKeyPEM = &key
		row.replay(t, auth, corpus.Now)
		cfg := serverconfig.DefaultServerConfig()
		cfg.Auth = *auth
		if err := ValidateStartup(cfg); (err == nil) != (row.Startup == "accepted") {
			t.Errorf("key %q, algorithms %v: startup %v, want it %s", row.Key, row.Algorithms, err, row.Startup)
		}
	}
}

// TestJWKSKeyConfusionCorpus: a published key verifies only its own kind of
// signature, whatever algorithms are allowed.
func TestJWKSKeyConfusionCorpus(t *testing.T) {
	var corpus struct {
		Keys  json.RawMessage
		Now   int64
		Cases []keyCase
	}
	securityCorpus(t, "jwks_key_confusion", &corpus)
	if len(corpus.Cases) == 0 {
		t.Fatal("no rows")
	}
	server := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, _ *http.Request) {
		_ = json.NewEncoder(w).Encode(map[string]any{"keys": corpus.Keys})
	}))
	t.Cleanup(server.Close)
	for _, row := range corpus.Cases {
		auth := row.auth()
		auth.JWTJWKSURL = &server.URL
		row.replay(t, auth, corpus.Now)
	}
}

// What is no DER of a public key is a secret, however it is cut short.
func TestDERThatIsNoPublicKey(t *testing.T) {
	for name, data := range map[string][]byte{
		"nothing":                         {},
		"a tag without a length":          {derSequence},
		"a length without its digits":     {derSequence, 0x82, 0x01},
		"a length beyond the end":         {derSequence, 0x82, 0x01, 0x00, derInteger},
		"a length no slice has":           append([]byte{derSequence, 0x88}, make([]byte, 0, 8)...),
		"content cut short":               {derSequence, 0x03, derInteger, 0x01},
		"three integers":                  {derSequence, 0x09, derInteger, 1, 1, derInteger, 1, 1, derInteger, 1, 1},
		"bits after an unnamed algorithm": {derSequence, 0x07, derSequence, 0x02, derInteger, 0x00, derBitString, 0x01, 0x00},
		"two keys": {
			derSequence, 0x06, derInteger, 1, 1, derInteger, 1, 1, derSequence, 0x06, derInteger, 1, 1, derInteger, 1, 1,
		},
	} {
		if isPublicDER(data) {
			t.Errorf("%s is taken for a public key", name)
		}
	}
	if !isPublicDER([]byte{derSequence, 0x82, 0x00, 0x06, derInteger, 1, 1, derInteger, 1, 1}) {
		t.Error("a PKCS #1 key with a long length is not recognized")
	}
}

// Whitespace is no secret: anybody can guess it.
func TestABlankSecretVerifiesNothing(t *testing.T) {
	for _, blank := range []string{"", " ", "\t\n", strings.Repeat(" ", 40)} {
		auth := jwtAuthConfig()
		auth.JWTPublicKeyPEM = &blank
		if _, err := NewLocalIdentityProvider(auth, nil, nil).PrincipalFromJWTToken(forge(t, jwt.SigningMethodHS256, blank+" ")); err == nil {
			t.Errorf("%q signs", blank)
		}
		if _, err := NewLocalIdentityProvider(auth, nil, nil).PrincipalFromJWTToken(forge(t, jwt.SigningMethodHS256, blank)); err == nil {
			t.Errorf("%q signs", blank)
		}
	}
}

// A mode nobody has heard of, or that names no way to sign in, lets in who has
// an API key and never falls back to tokens.
func TestAnUnknownModeTakesOnlyAnAPIKey(t *testing.T) {
	for _, mode := range []string{"", "api_key", "webhook", "unheard-of", "dev_token"} {
		auth := jwtAuthConfig()
		auth.Mode, auth.APIKeysEnabled = mode, true // pragma: allowlist secret
		keys := NewApiKeyStore()
		raw, _, err := keys.CreateForTenant("acme", "operator", NewSet("operator"), nil)
		if err != nil {
			t.Fatal(err)
		}
		idp := NewLocalIdentityProvider(auth, keys, nil)
		token := map[string]string{"Authorization": "Bearer " + forge(t, jwt.SigningMethodHS256, testKey)}
		p, err := idp.Authenticate(context.Background(), &Request{Headers: token})
		if known := mode == "api_key" || mode == "webhook"; (err == nil) != known || known && p.SubjectID != "anonymous" {
			t.Errorf("mode %q: a token made %+v, %v", mode, p, err)
		}
		p, err = idp.Authenticate(context.Background(), &Request{Headers: map[string]string{"X-API-Key": raw}})
		if err != nil || !p.Roles.Has("operator") {
			t.Errorf("mode %q with an API key: %+v, %v", mode, p, err)
		}
		auth.Mode = "jwt"
		if _, err := idp.Authenticate(context.Background(), &Request{Headers: token}); err != nil {
			t.Errorf("the token is no good: %v", err)
		}
	}
}

// TestJWTKeyKindsCorpus: an Edwards or an elliptic curve key verifies the
// signatures of its own algorithm, where that one is allowed, and no others.
// Ed448 and ES256K are the exceptions: no library here has them, and so what the
// reference accepts of those is refused.
func TestJWTKeyKindsCorpus(t *testing.T) {
	type kindCase struct {
		keyCase
		PEM string
	}
	var corpus struct {
		Keys      []json.RawMessage
		PEMs      map[string]string
		Now       int64
		Cases     []kindCase
		JWKSCases []kindCase `json:"jwks_cases"`
	}
	securityCorpus(t, "jwt_key_kinds", &corpus)
	if len(corpus.Cases) == 0 || len(corpus.JWKSCases) == 0 {
		t.Fatal("no rows")
	}
	server := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, _ *http.Request) {
		_ = json.NewEncoder(w).Encode(map[string]any{"keys": corpus.Keys})
	}))
	t.Cleanup(server.Close)
	for _, row := range append(corpus.Cases, corpus.JWKSCases...) {
		if row.Signed == "ES256K" || strings.HasPrefix(row.PEM+row.Kid, "Ed448") {
			row.Outcome = "refused"
		}
		auth := row.auth()
		if key, given := corpus.PEMs[row.PEM]; given {
			row.Key, auth.JWTPublicKeyPEM = row.PEM, &key
		} else {
			auth.JWTJWKSURL = &server.URL
		}
		row.replay(t, auth, corpus.Now)
	}
}
