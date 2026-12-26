//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package server

import (
	"maps"
	"net/http"
	"testing"
)

// The principal cookie holds any name. That it is Python's is the corpus's to say
// (serverlogins_golden § principal_cookie, replayed in cli).
func TestACookieHoldsAnyName(t *testing.T) {
	for name, want := range map[string]string{
		"ada":            "ada",
		"Jürgen":         "J%C3%BCrgen",
		"50% \x7f\n":     `"50%25 %7F%0A"`,
		"Ada Lovelace":   `"Ada Lovelace"`,
		`a "b" \c`:       `"a \"b\" \\c"`,
		"one, two; more": `"one\054 two\073 more"`,
	} {
		set := quotedCookie(nameInCookie(name))
		if set != want {
			t.Errorf("%q: set %s, want %s", name, set, want)
		}
		if read := unquotedCookie(set); read != nameInCookie(name) {
			t.Errorf("%q: read %q", name, read)
		}
	}
}

func TestEveryCookieOfARequestIsRead(t *testing.T) {
	r := &http.Request{Header: http.Header{"Cookie": {`a=1; b="x\073y"; a=2;; bare; c=`, `d="`}}}
	want := map[string]string{"a": "2", "b": "x;y", "": "bare", "c": "", "d": `"`}
	if got := cookiesOf(r); !maps.Equal(got, want) {
		t.Errorf("%q, want %q", got, want)
	}
}
