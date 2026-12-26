//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package manager

import (
	"context"
	"net/http"
	"net/http/httptest"
	"strings"
	"testing"
)

// nestings are how deep the documents of these tests nest, and whether that may be.
var nestings = map[int]bool{64: true, 65: false, 5000: false, 200000: false}

// nesting is an array that is depth deep.
func nesting(depth int) string { return strings.Repeat("[", depth) + strings.Repeat("]", depth) }

// How deep a request, or the answer of the spawn policy, nests is checked before it is
// read.
func TestARequestNestsNoDeeperThanItMay(t *testing.T) {
	s, h := newTestServer(t, sleepCmd("30"))
	defer s.M.KillAll()
	for depth, may := range nestings {
		body := `{"pad":` + nesting(depth-1) + `}`
		if code, said := doJSON(t, h, "POST", "/swarm/desired", body); (code == http.StatusOK) != may {
			t.Errorf("a wish %d deep: %d %v", depth, code, said)
		}
		if _, said := doJSON(t, h, "POST", "/swarm/spawn-batch", body); (said["error"] != "invalid request body") != may {
			t.Errorf("a batch %d deep: %v", depth, said)
		}
		gate := NewWebhookAgentSpawnPolicyGate(answering(t, `{"allow":true,"pad":`+nesting(depth-1)+`}`), "", 5, nil)
		if allowed := gate.InterceptSpawn(context.Background(), "a", "c.yaml", nil); allowed != may {
			t.Errorf("an answer %d deep: %v", depth, allowed)
		}
	}
}

// answering is the address of an endpoint that always gives this answer.
func answering(t *testing.T, body string) string {
	t.Helper()
	endpoint := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, _ *http.Request) {
		_, _ = w.Write([]byte(body))
	}))
	t.Cleanup(endpoint.Close)
	return endpoint.URL
}
