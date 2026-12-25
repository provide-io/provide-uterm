//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package serverauth

import (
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

	jwt "github.com/golang-jwt/jwt/v5"

	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/egress"
)

// jwksCache is the process-wide JWKS document cache keyed by URL, mirroring
// auth._JWKS_CLIENT_CACHE (one entry per issuer in practice, capped).
var (
	jwksCacheMu  sync.Mutex
	jwksCache    = map[string]map[string]any{} // url -> kid -> key
	jwksCacheMax = 16
	// jwksHTTPClient is the fetcher; overridable in tests.
	jwksHTTPClient = &http.Client{Timeout: 10 * time.Second}
)

type jwkKey struct {
	Kty string `json:"kty"`
	Kid string `json:"kid"`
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

// resolveJWKSKey fetches (and caches) the JWKS document for url and returns the
// key matching the token's kid header. Ports the JWKS path of
// _resolve_jwt_key (which Python delegates to PyJWKClient).
func resolveJWKSKey(url string, token *jwt.Token) (any, error) {
	kid, _ := token.Header["kid"].(string)
	jwksCacheMu.Lock()
	keys := jwksCache[url]
	jwksCacheMu.Unlock()
	if keys == nil {
		fetched, err := fetchJWKS(url)
		if err != nil {
			return nil, err
		}
		jwksCacheMu.Lock()
		if len(jwksCache) >= jwksCacheMax {
			for k := range jwksCache { // evict one (map order is arbitrary)
				delete(jwksCache, k)
				break
			}
		}
		jwksCache[url] = fetched
		keys = fetched
		jwksCacheMu.Unlock()
	}
	if key, ok := keys[kid]; ok {
		return key, nil
	}
	// Single-key JWKS documents often omit kid; accept the sole key.
	if len(keys) == 1 {
		for _, key := range keys {
			return key, nil
		}
	}
	return nil, fmt.Errorf("no JWKS key matches kid %q", kid)
}

func fetchJWKS(url string) (map[string]any, error) {
	req, err := http.NewRequest(http.MethodGet, url, nil)
	if err != nil {
		return nil, errors.New(egress.ErrorText(err)) // the set's URL may hold a password
	}
	resp, err := jwksHTTPClient.Do(req)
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

// resetJWKSCache clears the cache (test hook).
func resetJWKSCache() {
	jwksCacheMu.Lock()
	jwksCache = map[string]map[string]any{}
	jwksCacheMu.Unlock()
}
