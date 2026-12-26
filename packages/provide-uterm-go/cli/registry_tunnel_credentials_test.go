//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package cli

import (
	"context"
	"net/http"
	"net/http/httptest"
	"path/filepath"
	"strings"
	"testing"

	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/tunnel"
)

// The credentials of a tunnel go with its session, whatever ends it: they
// would open a later session of the same name.
func TestARemovedSessionTakesItsTunnelCredentials(t *testing.T) {
	t.Setenv("UTERM_DEV_TOKEN_PATH", filepath.Join(t.TempDir(), "token"))
	cfg := buildFailureConfig()
	cfg.Auth.Mode = "dev_token"
	b, err := buildServerFromConfig(context.Background(), cfg, "")
	if err != nil {
		t.Fatal(err)
	}
	t.Cleanup(func() { _ = b.shutdown() })
	ask := func(method, path, body string) {
		request := httptest.NewRequest(method, path, strings.NewReader(body))
		request.Header.Set("Authorization", "Bearer "+b.devToken)
		request.Header.Set("Content-Type", "application/json")
		answer := httptest.NewRecorder()
		b.srv.Handler().ServeHTTP(answer, request)
		if answer.Code != http.StatusOK {
			t.Fatalf("%s %s: %d %s", method, path, answer.Code, answer.Body)
		}
	}
	for name, remove := range map[string]func(){
		"delete":      func() { ask(http.MethodDelete, "/api/sessions/shared", "") },
		"bulk delete": func() { ask(http.MethodDelete, "/api/sessions", `{"filter":{}}`) },
		// What the retention sweep and the end of a PAM login call.
		"registry": func() { _ = b.registry.DeleteSession(context.Background(), "shared") },
	} {
		ctx, store := context.Background(), b.tunnelStore
		var invites []string
		for _, id := range []string{"shared", "other"} {
			if _, known := b.registry.GetDefinition(ctx, id); !known {
				if _, err := b.registry.CreateSession(ctx, map[string]any{"session_id": id}); err != nil {
					t.Fatal(err)
				}
			}
			store.PutToken(id, tunnel.TokenRecord{ShareTokenHash: tunnel.HashToken("share"), ExpiresAt: 9e9})
			viewer, operator := store.IssueInvites(id, "share", "control", 9e9, 1, nil)
			invites = append(invites, viewer, operator)
		}
		remove()
		if _, kept := store.GetToken("shared"); kept {
			t.Errorf("%s left the tokens", name)
		}
		for _, invite := range invites[:2] {
			if store.ConsumeInvite(invite, "shared", 1) != nil {
				t.Errorf("%s left an invite", name)
			}
		}
		if name == "bulk delete" {
			continue // took the other session too
		}
		if _, kept := store.GetToken("other"); !kept || store.ConsumeInvite(invites[2], "other", 1) == nil {
			t.Errorf("%s took the credentials of another session", name)
		}
	}
}
