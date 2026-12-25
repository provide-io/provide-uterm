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
	"encoding/json"
	"errors"
	"fmt"
	"io"
	"math"
	"math/big"
	"net/http"
	"sync"
	"time"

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
)

type jwkKey struct {
	Kty string `json:"kty"`
	Kid string `json:"kid"`
	Use string `json:"use"`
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
// PyJWKClient as _resolve_jwt_key uses it.
type keySet struct {
	url    string
	client *egress.WebhookClient
	now    func() time.Time

	mu      sync.Mutex
	keys    map[string]any // by kid
	fetched time.Time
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
// been published since, which is worth a look now and then.
func (s *keySet) key(ctx context.Context, kid string) (any, error) {
	asked := s.now()
	s.mu.Lock()
	defer s.mu.Unlock()
	if s.keys == nil || s.now().Sub(s.fetched) >= jwksLifespan {
		if err := s.refresh(ctx, asked); err != nil {
			return nil, err
		}
	}
	key, ok := s.keys[kid]
	if !ok && s.now().Sub(s.fetched) >= jwksCooldown {
		if err := s.refresh(ctx, asked); err != nil {
			return nil, err
		}
		key, ok = s.keys[kid]
	}
	if !ok {
		return nil, fmt.Errorf("no JWKS key matches kid %q", kid)
	}
	return key, nil
}

// refresh fetches the set for a token that came at asked. Tokens that waited for
// a fetch that failed share its failure, or they would each wait out a timeout.
func (s *keySet) refresh(ctx context.Context, asked time.Time) error {
	if s.err != nil && s.failed.After(asked) {
		return s.err
	}
	keys, err := s.fetch(ctx)
	if s.err = err; err != nil {
		s.failed = s.now()
		return err
	}
	s.keys, s.fetched = keys, s.now()
	return nil
}

func (s *keySet) fetch(ctx context.Context) (map[string]any, error) {
	req, err := http.NewRequestWithContext(ctx, http.MethodGet, s.url, nil)
	if err != nil {
		return nil, errors.New(egress.ErrorText(err)) // the set's URL may hold a password
	}
	resp, err := s.client.Do(req)
	if err != nil {
		return nil, errors.New(egress.ErrorText(err))
	}
	defer func() { _ = resp.Body.Close() }()
	if resp.StatusCode != http.StatusOK {
		return nil, fmt.Errorf("JWKS fetch failed: status %d", resp.StatusCode)
	}
	body, err := readResponse(resp.Body)
	if err != nil {
		return nil, err
	}
	var set jwkSet
	if err := json.Unmarshal(body, &set); err != nil {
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

// maxResponseBytes bounds what a key set or an identity provider may answer.
const maxResponseBytes = 1 << 20

// readResponse reads all of body, refusing one longer than maxResponseBytes.
func readResponse(body io.Reader) ([]byte, error) {
	raw, err := io.ReadAll(io.LimitReader(body, maxResponseBytes+1))
	if err != nil {
		return nil, err
	}
	if len(raw) > maxResponseBytes {
		return nil, fmt.Errorf("the response is longer than %d bytes", maxResponseBytes)
	}
	return raw, nil
}

// key returns what k verifies with. Its type is what keeps it to its own kind of
// signature: only bytes verify an HMAC, and nothing else.
func (k jwkKey) key() (any, error) {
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
