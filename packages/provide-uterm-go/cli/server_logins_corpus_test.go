//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package cli

import (
	"context"
	"encoding/json"
	"net/http"
	"os"
	"strings"
	"testing"

	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/server"
	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/serverauth"
	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/sharedcorpus"
)

func loginsCorpus(t *testing.T, section string, rows any) {
	t.Helper()
	raw, err := os.ReadFile(sharedcorpus.Path(t, "serverlogins_golden.json"))
	if err != nil {
		t.Fatal(err)
	}
	var corpus map[string]json.RawMessage
	if err := json.Unmarshal(raw, &corpus); err != nil {
		t.Fatal(err)
	}
	if err := json.Unmarshal(corpus[section], rows); err != nil {
		t.Fatalf("%s: %v", section, err)
	}
}

// whoCame is an authenticator that notes the last one it let in.
type whoCame struct {
	serverauth.Authenticator
	subject string
}

func (a *whoCame) Authenticate(ctx context.Context, req *serverauth.Request) (*serverauth.Principal, error) {
	principal, err := a.Authenticator.Authenticate(ctx, req)
	if principal != nil {
		a.subject = principal.SubjectID
	}
	return principal, err
}

// TestPrincipalCookieCorpus replays serverlogins_golden § principal_cookie: a page is
// shown to everybody, whatever their name, and header mode reads the name back that
// the page left in its cookie.
func TestPrincipalCookieCorpus(t *testing.T) {
	var rows []struct{ Subject, Set, Read string }
	loginsCorpus(t, "principal_cookie", &rows)
	if len(rows) == 0 {
		t.Fatal("there are no rows")
	}
	const cookie = "uterm_principal="
	sets := map[string]string{}
	proof{ask: func(s *provenServer) any {
		for _, row := range rows {
			page := s.do(ask{path: "/app/", claims: document{"sub": row.Subject, "roles": "admin"}})
			if page.status != http.StatusOK {
				t.Errorf("%q: the page is a %d", row.Subject, page.status)
			}
			for _, line := range page.header.Values("Set-Cookie") {
				if value, is := strings.CutPrefix(line, cookie); is {
					sets[row.Subject], _, _ = strings.Cut(value, "; Path=/")
				}
			}
		}
		return nil
	}}.answer(t, document{})
	auth := &whoCame{}
	proof{seam: func(deps *server.Deps) {
		auth.Authenticator = deps.Auth
		deps.Auth = auth
	}, ask: func(s *provenServer) any {
		for _, row := range rows {
			if row.Subject == "\ufffd" {
				// A lone surrogate, which Go reads as this character wherever it comes
				// from, and Python writes as a question mark.
				row.Set, row.Read = "%EF%BF%BD", row.Subject
			}
			if set := sets[row.Subject]; set != row.Set {
				t.Errorf("%q: set %q, want %q", row.Subject, set, row.Set)
			}
			auth.subject = ""
			s.do(proxied("/app/", "Cookie", cookie+row.Set))
			if auth.subject != row.Read {
				t.Errorf("%s: read %q, want %q", row.Set, auth.subject, row.Read)
			}
		}
		return nil
	}}.answer(t, byHeader)
}

// TestAPIKeyTenantCorpus replays serverlogins_golden § api_key: a key belongs to the
// tenant of whoever creates it, and without one there is no key.
func TestAPIKeyTenantCorpus(t *testing.T) {
	var rows []struct {
		Tenant   *string
		Body     document
		Status   int
		Detail   any
		TenantID any `json:"tenant_id"`
		LogsIn   any `json:"logs_in"`
	}
	loginsCorpus(t, "api_key", &rows)
	if len(rows) == 0 {
		t.Fatal("there are no rows")
	}
	proof{ask: func(s *provenServer) any {
		for _, row := range rows {
			claims := document{"roles": "admin"}
			if row.Tenant != nil {
				claims["tenant_id"] = *row.Tenant
			}
			made := s.do(ask{path: "/api/keys", claims: claims, body: row.Body})
			var logsIn any
			if key, is := made.object["key"].(string); is {
				logsIn = float64(s.do(proxied(sessionsPath, "X-API-Key", key)).status)
			}
			if made.status != row.Status || made.object["detail"] != row.Detail || made.object["tenant_id"] != row.TenantID || logsIn != row.LogsIn {
				t.Errorf("%v: %d %s, logs in: %v", row, made.status, made.body, logsIn)
			}
		}
		return nil
	}}.answer(t, document{"auth": document{"api_keys_enabled": true}})
}
