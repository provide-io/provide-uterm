//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package serverauth

import (
	"context"
	"crypto/rsa"
	"encoding/base64"
	"fmt"
	"net/http"
	"net/http/httptest"
	"strings"
	"testing"
	"time"
)

func serving(t *testing.T, body string) string {
	t.Helper()
	srv := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, _ *http.Request) {
		_, _ = w.Write([]byte(body))
	}))
	t.Cleanup(srv.Close)
	return srv.URL
}

// A key whose exponent the RSA code cannot use is passed over. One longer than
// eight bytes used to end the process.
func TestJWKSPassesOverAKeyWithAnUnusableExponent(t *testing.T) {
	key := func(kid string, exponent []byte) string {
		return fmt.Sprintf(`{"kty":"RSA","kid":%q,"n":%q,"e":%q}`, kid,
			base64.RawURLEncoding.EncodeToString([]byte{0xc1, 2, 3}), base64.RawURLEncoding.EncodeToString(exponent))
	}
	for name, exponent := range map[string][]byte{
		"nothing": {}, "zero": {0}, "one": {1},
		"past 31 bits":     {0x80, 0, 0, 0},
		"past 63 bits":     {0xff, 0, 0, 0, 0, 0, 0, 1},
		"nine bytes":       {1, 0, 0, 0, 0, 0, 0, 0, 1},
		"a thousand bytes": []byte(strings.Repeat("\x01", 1000)),
	} {
		keys, err := newKeySet(serving(t, `{"keys":[`+key("bad", exponent)+`,`+key("good", []byte{1, 0, 1})+`]}`), nil, time.Now).fetch(context.Background())
		if err != nil {
			t.Errorf("%s: %v", name, err)
			continue
		}
		if good, ok := keys["good"].(*rsa.PublicKey); len(keys) != 1 || !ok || good.E != 65537 {
			t.Errorf("%s: keys %v", name, keys)
		}
	}
	keys, err := newKeySet(serving(t, `{"keys":[`+key("padded", []byte{0, 0, 0, 0, 0, 0, 0, 0, 1, 0, 1})+`]}`), nil, time.Now).fetch(context.Background())
	if err != nil || keys["padded"].(*rsa.PublicKey).E != 65537 {
		t.Errorf("leading zeros: %v, %v", keys, err)
	}
}

// Neither answer may fill the memory: past 1 MiB it is refused, whatever it says.
func TestAuthResponsesAreBounded(t *testing.T) {
	for _, c := range []struct {
		size    int
		refused bool
	}{{maxResponseBytes, false}, {maxResponseBytes + 1, true}} {
		pad := func(document string) string { return document + strings.Repeat(" ", c.size-len(document)) }

		_, err := newKeySet(serving(t, pad(`{"keys":[{"kty":"RSA","kid":"a","n":"wQID","e":"AQAB"}]}`)), nil, time.Now).fetch(context.Background())
		if (err != nil) != c.refused {
			t.Errorf("a key set of %d bytes: %v", c.size, err)
		}

		idp, err := NewWebhookIdentityProvider(serving(t, pad(`{"subject_id":"ada"}`)), WebhookIDPOptions{})
		if err != nil {
			t.Fatal(err)
		}
		if body, _, err := idp.post(context.Background(), nil, nil); (err != nil) != c.refused {
			t.Errorf("an identity of %d bytes: %d bytes, %v", c.size, len(body), err)
		}
	}
}
