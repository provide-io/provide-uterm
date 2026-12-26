//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package serverauth

import (
	"context"
	"crypto/ecdsa"
	"crypto/ed25519"
	"crypto/elliptic"
	"crypto/rsa"
	"encoding/base64"
	"errors"
	"fmt"
	"math"
	"math/big"
	"net/http"
	"slices"
	"sync"
	"time"

	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/boundedjson"
	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/egress"
)

const (
	jwksTimeout = 10 * time.Second
	// jwksLifespan is how long a key set is believed, and so how long a key that
	// was withdrawn still verifies.
	jwksLifespan = 5 * time.Minute
	// jwksCooldown is the least time between two fetches that tokens naming an
	// unknown key can cause.
	jwksCooldown = 30 * time.Second
	// jwksBackoff is how long a failed fetch stands. Tokens that need the set would
	// otherwise each wait out a timeout of their own.
	jwksBackoff = 5 * time.Second
)

type jwkKey struct {
	Kty string `json:"kty"`
	Kid string `json:"kid"`
	Use string `json:"use"`
	Alg any    `json:"alg"`
	N   string `json:"n"`
	E   string `json:"e"`
	K   string `json:"k"`
	Crv string `json:"crv"`
	X   string `json:"x"`
	Y   string `json:"y"`
}

type jwkSet struct {
	Keys []jwkKey `json:"keys"`
}

// keySet is what a JWKS URL publishes, fetched when a token needs it. Port of
// server/jwks.JwksClient.
type keySet struct {
	url    string
	client *egress.WebhookClient
	now    func() time.Time

	mu      sync.Mutex     // held for no fetch
	keys    map[string]any // by kid
	fetched time.Time

	fetching sync.Mutex // held for the whole of one
	// err is why the last fetch failed, at failed.
	err    error
	failed time.Time
}

// newKeySet returns the keys at url, which guard rules on reaching. An operator
// configured the URL as they do a webhook's, and the same rules apply.
func newKeySet(url string, guard *egress.Guard, now func() time.Time) *keySet {
	return &keySet{url: url, client: guard.WebhookClient(jwksTimeout), now: now}
}

// key returns the key that a token names. One the set does not hold may have
// been published since, which is worth a look now and then. A key that is held
// waits for nobody's look: anyone can make up a kid, and the issuer may hang.
func (s *keySet) key(kid string) (any, error) {
	key, worthALook := s.held(kid)
	if worthALook {
		s.fetching.Lock()
		defer s.fetching.Unlock()
		if key, worthALook = s.held(kid); worthALook { // still, after the wait
			if err := s.refresh(); err != nil {
				return nil, err
			}
			key, _ = s.held(kid)
		}
	}
	if key == nil {
		return nil, fmt.Errorf("no JWKS key matches kid %q", kid)
	}
	return key, nil
}

// held returns the key kid of the set, if that is not too old and holds it, and
// otherwise whether to fetch the set.
func (s *keySet) held(kid string) (key any, worthALook bool) {
	s.mu.Lock()
	defer s.mu.Unlock()
	age := s.now().Sub(s.fetched)
	if s.keys == nil || age >= jwksLifespan {
		return nil, true
	}
	if key = s.keys[kid]; key != nil {
		return key, false
	}
	return nil, age >= jwksCooldown
}

// refresh fetches the set, unless that failed a moment ago.
func (s *keySet) refresh() error {
	if s.err != nil && s.now().Sub(s.failed) < jwksBackoff {
		return s.err
	}
	// Not the context of a request: one that is given up would fail all others.
	keys, err := s.fetch(context.Background())
	if s.err = err; err != nil {
		s.failed = s.now()
		return err
	}
	s.mu.Lock()
	defer s.mu.Unlock()
	s.keys, s.fetched = keys, s.now()
	return nil
}

func (s *keySet) fetch(ctx context.Context) (map[string]any, error) {
	req, err := http.NewRequestWithContext(ctx, http.MethodGet, s.url, nil)
	if err != nil {
		return nil, errors.New(egress.ErrorText(err)) // the set's URL may hold a password
	}
	answer, err := s.client.Exchange(req)
	if err != nil {
		return nil, errors.New(egress.ErrorText(err))
	}
	if answer.Status != http.StatusOK {
		return nil, fmt.Errorf("JWKS fetch failed: status %d", answer.Status)
	}
	var set jwkSet
	if err := boundedjson.Unmarshal(answer.Body, &set); err != nil {
		return nil, err
	}
	out := map[string]any{}
	for _, k := range set.Keys {
		if k.Kid == "" || k.Use != "" && k.Use != "sig" {
			continue // no token can name it, or it signs nothing
		}
		if key, err := k.key(); err == nil {
			out[k.Kid] = key
		} // else it may serve another client; it does not spoil the set
	}
	if len(out) == 0 {
		return nil, errors.New("JWKS document contained no usable keys")
	}
	return out, nil
}

// algorithms are those that a key of each type can say it is for.
var algorithms = map[string][]string{
	"RSA": {"RS256", "RS384", "RS512", "PS256", "PS384", "PS512"},
	"oct": {"HS256", "HS384", "HS512"},
	"EC":  {"ES256", "ES384", "ES512", "ES521"},
	"OKP": {"EdDSA"},
}

// key returns what k verifies with. Its type is what keeps it to its own kind of
// signature: only bytes verify an HMAC, and nothing else.
//
// The reference also has Ed448 keys and, for ES256K, those on secp256k1. Neither
// the standard library nor golang-jwt does, so tokens signed with them are
// refused, and no other algorithm stands in for one.
func (k jwkKey) key() (any, error) {
	if alg, _ := k.Alg.(string); k.Alg != nil && k.Alg != "" && !slices.Contains(algorithms[k.Kty], alg) {
		return nil, fmt.Errorf("a key of the type %q is for no algorithm %v", k.Kty, k.Alg)
	}
	switch k.Kty {
	case "RSA":
		return rsaFromJWK(k)
	case "oct":
		secret, err := base64.RawURLEncoding.DecodeString(k.K)
		if err != nil || len(secret) == 0 {
			return nil, errors.New("the shared secret is unreadable")
		}
		return hmacSecret(string(secret))
	case "EC":
		return ecFromJWK(k)
	case "OKP":
		public, err := base64.RawURLEncoding.DecodeString(k.X)
		if err != nil || k.Crv != "Ed25519" || len(public) != ed25519.PublicKeySize {
			return nil, errors.New("the key is no Ed25519 key")
		}
		return ed25519.PublicKey(public), nil
	default:
		return nil, fmt.Errorf("no key of the type %q is supported", k.Kty)
	}
}

func ecFromJWK(k jwkKey) (*ecdsa.PublicKey, error) {
	curve, ok := map[string]elliptic.Curve{
		"P-256": elliptic.P256(), "P-384": elliptic.P384(), "P-521": elliptic.P521(),
	}[k.Crv]
	if !ok {
		return nil, fmt.Errorf("no curve %q is supported", k.Crv)
	}
	const uncompressed = 4
	point := []byte{uncompressed}
	for _, text := range []string{k.X, k.Y} {
		coordinate, err := base64.RawURLEncoding.DecodeString(text)
		if err != nil {
			return nil, err
		}
		point = append(point, coordinate...)
	}
	return ecdsa.ParseUncompressedPublicKey(curve, point)
}

func rsaFromJWK(k jwkKey) (*rsa.PublicKey, error) {
	nBytes, err := base64.RawURLEncoding.DecodeString(k.N)
	if err != nil {
		return nil, err
	}
	eBytes, err := base64.RawURLEncoding.DecodeString(k.E)
	if err != nil {
		return nil, err
	}
	exponent := new(big.Int).SetBytes(eBytes)
	if !exponent.IsInt64() || exponent.Int64() < 2 || exponent.Int64() > math.MaxInt32 {
		return nil, errors.New("the RSA exponent is not one crypto/rsa can use")
	}
	return &rsa.PublicKey{N: new(big.Int).SetBytes(nBytes), E: int(exponent.Int64())}, nil
}
