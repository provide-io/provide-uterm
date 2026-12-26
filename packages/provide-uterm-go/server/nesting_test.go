//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package server

import (
	"net/http"
	"net/http/httptest"
	"strings"
	"testing"

	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/recording"
)

// nestings are how deep the documents of these tests nest, and whether that may be.
var nestings = map[int]bool{64: true, 65: false, 5000: false, 200000: false}

// nesting is an array that is depth deep.
func nesting(depth int) string { return strings.Repeat("[", depth) + strings.Repeat("]", depth) }

// How deep a request nests is checked before it is read; one that nests deeper than it
// may is what one that is no JSON is.
func TestARequestNestsNoDeeperThanItMay(t *testing.T) {
	ts := newTestServer(t, nil)
	ts.reg.add("s1", "admin1", "public")
	for depth, may := range nestings {
		pad := `"pad":` + nesting(depth-1) + `}`
		rec := ts.do("POST", "/api/keys", `{"name":"k","scopes":["viewer"],`+pad, tenantHeaders("admin", "acme"))
		if (rec.Code == http.StatusOK) != may || !may && !strings.Contains(rec.Body.String(), "invalid request body") {
			t.Errorf("a key %d deep: %d %s", depth, rec.Code, rec.Body.String())
		}
		request := httptest.NewRequest(http.MethodPatch, "/", strings.NewReader("{"+pad))
		request.Header.Set("Content-Type", "application/json")
		if _, ok := previousBody(httptest.NewRecorder(), request); ok != may {
			t.Errorf("a previous session %d deep: %v", depth, ok)
		}
	}
}

// The same is true of the answer of each webhook that is read.
func TestAWebhooksAnswerNestsNoDeeperThanItMay(t *testing.T) {
	bodies := map[string]string{
		"identity_provider": `{"subject_id":"u",`,
		"authorization":     `{"is_admin":true,"allowed":true,"allow":true,`,
		"input_policy":      `{"action":"allow",`,
		"fanout_policy":     `{"action":"allow",`,
		"behavioral_audit":  `{"action":"allow",`,
		"recording":         `{"exists":true,`,
		"pam_owner_hook":    `{"nonce":"n","owner":"alice",`,
		"pam_relay_tunnel":  `{"worker_token":"t","ws_endpoint":"w",`,
	}
	for name, body := range bodies {
		for depth, may := range nestings {
			if taken := answeredBy[name](answersWith(t, name, body+`"pad":`+nesting(depth-1)+`}`, 0)); taken != may {
				t.Errorf("%s, %d deep: taken = %v", name, depth, taken)
			}
		}
	}
	for depth, may := range nestings {
		store := newWebhookStore(t, &fakeRecorder{entries: `{"entries":[{"event":"read"}],"pad":` + nesting(depth-1) + `}`}, "")
		if entries, err := store.GetEntries("s1", recording.Query{}); err != nil || (len(entries) == 1) != may {
			t.Errorf("a recording %d deep: %v, %v", depth, entries, err)
		}
	}
}
