//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package serverauth

import (
	"context"
	"encoding/base64"
	"errors"
	"fmt"
	"strings"
	"testing"
	"time"

	"github.com/golang-jwt/jwt/v5"
	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/boundedjson"
	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/egress"
)

// nestings are how deep the documents of these tests nest, and whether that may be.
var nestings = map[int]bool{64: true, 65: false, 5000: false, 200000: false}

// nesting is an array that is depth deep.
func nesting(depth int) string { return strings.Repeat("[", depth) + strings.Repeat("]", depth) }

// tokenOf is a token of these texts, signed with testKey.
func tokenOf(t *testing.T, header, claims string) string {
	t.Helper()
	encode := base64.RawURLEncoding.EncodeToString
	text := encode([]byte(header)) + "." + encode([]byte(claims))
	signature, err := jwt.SigningMethodHS256.Sign(text, []byte(testKey))
	if err != nil {
		t.Fatal(err)
	}
	return text + "." + encode(signature)
}

// How deep a token nests is checked before it is read, header and claims alike.
func TestATokenNestsNoDeeperThanItMay(t *testing.T) {
	idp := NewLocalIdentityProvider(jwtAuthConfig(), nil, nil)
	now := time.Now().Unix()
	for depth, may := range nestings {
		pad := `,"pad":` + nesting(depth-1) + `}`
		header := `{"alg":"HS256","typ":"JWT"`
		claims := fmt.Sprintf(`{"sub":"ada","roles":["viewer"],"iss":"provide-uterm","aud":"provide-uterm-server","iat":%d,"exp":%d`, now, now+600)
		for what, token := range map[string]string{
			"claims": tokenOf(t, header+"}", claims+pad), "header": tokenOf(t, header+pad, claims+"}"),
		} {
			principal, err := idp.PrincipalFromJWTToken(token)
			if (err == nil) != may || (principal != nil) != may {
				t.Errorf("%s of depth %d: %v, %v", what, depth, principal, err)
			}
		}
	}
	if _, err := idp.PrincipalFromJWTToken("!.!.!"); err == nil {
		t.Error("a token that is no base64 is taken")
	}
}

// The same is true of a key set. This one holds no key, which is found out later.
func TestAKeySetNestsNoDeeperThanItMay(t *testing.T) {
	for depth, may := range nestings {
		url := serving(t, `{"keys":[],"pad":`+nesting(depth-1)+`}`)
		_, err := newKeySet(url, egress.NewGuard(nil, nil), time.Now).fetch(context.Background())
		if err == nil || errors.Is(err, boundedjson.ErrTooDeep) == may {
			t.Errorf("%d deep: %v", depth, err)
		}
	}
}
