//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package cli

import (
	"encoding/json"
	"net/http"
	"os"
	"reflect"
	"strings"
	"testing"

	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/sharedcorpus"
)

// TestTenantMakesCorpus replays tenantaccess_golden.json § makes: what somebody makes
// is of their tenant, and nobody says which that is; and § logins: a login of alice of
// acme is open, and somebody tells of one of the same name on the same terminal. The
// other parts are replayed in package server.
func TestTenantMakesCorpus(t *testing.T) {
	raw, err := os.ReadFile(sharedcorpus.Path(t, "tenantaccess_golden.json"))
	if err != nil {
		t.Fatal(err)
	}
	var corpus struct {
		People map[string]struct {
			Subject, Role string
			Tenant        *string
		}
		Makes []struct {
			Method, Path string
			Body         document
			Refused      struct {
				Status int
				Body   document
			}
			TenantID map[string]any `json:"tenant_id"`
		}
		Logins []struct {
			By, Event string
			Status    int
			There     bool
		}
	}
	if err := json.Unmarshal(raw, &corpus); err != nil || min(len(corpus.Makes), len(corpus.Logins)) == 0 || len(corpus.People) == 0 {
		t.Fatalf("%d rows, %v", len(corpus.Makes), err)
	}
	claims := func(name string) document {
		who := corpus.People[name]
		said := document{"sub": who.Subject, "roles": who.Role}
		if who.Tenant != nil {
			said["tenant_id"] = *who.Tenant
		}
		return said
	}
	profile := document{"name": "p", "connector_type": "ssh", "host": "192.0.2.1"}
	for _, row := range corpus.Makes {
		if row.TenantID == nil { // a change, which makes nothing
			row.TenantID = map[string]any{"alice of acme": nil}
		}
		for name, want := range row.TenantID {
			who := claims(name)
			proof{ask: func(s *provenServer) any {
				path := row.Path
				if strings.Contains(path, "{profile_id}") {
					id, _ := s.do(ask{path: "/api/profiles", claims: who, body: profile}).object["profile_id"].(string)
					path = strings.Replace(path, "{profile_id}", id, 1)
				}
				claimed := document{"tenant_id": "acme"}
				for key, value := range row.Body {
					claimed[key] = value
				}
				refused := s.do(ask{method: row.Method, path: path, claims: who, body: claimed})
				if refused.status != row.Refused.Status || !reflect.DeepEqual(refused.object, row.Refused.Body) {
					t.Errorf("%s: %s %s that names a tenant: %+v, want %+v", name, row.Method, row.Path, refused, row.Refused)
				}
				if row.Method != http.MethodPost {
					return nil
				}
				made := s.do(ask{path: path, claims: who, body: row.Body}).object
				for _, key := range []string{"session_id", "tunnel_id"} {
					if id, ok := made[key].(string); ok {
						made = s.do(ask{path: sessionsPath + "/" + id, claims: who}).object
						break
					}
				}
				if got, there := made["tenant_id"]; !there || got != want {
					t.Errorf("%s: what %s %s makes is of %v, want %v", name, row.Method, row.Path, made, want)
				}
				return nil
			}}.answer(t, document{
				"profiles": document{"directory": t.TempDir()},
				"sessions": []any{document{"session_id": "acmes-private", "connector_type": "shell", "auto_start": false,
					"visibility": "private", "owner": "alice", "tenant_id": "acme"}},
			})
		}
	}
	for _, row := range corpus.Logins {
		proof{ask: func(s *provenServer) any {
			tell := func(name, event string) reply {
				return s.do(ask{path: "/api/pam-events", claims: claims(name),
					body: document{"event": event, "username": "alice", "tty": "/dev/pts/3"}})
			}
			opened, _ := tell("alice of acme", "open").object["session_id"].(string)
			told := tell(row.By, row.Event)
			there := s.do(ask{path: sessionsPath + "/" + opened, claims: claims("root")}).status == http.StatusOK
			if opened == "" || told.status != row.Status || there != row.There {
				t.Errorf("%s tells of an %s: %d %s, there %v; want %d, %v",
					row.By, row.Event, told.status, told.body, there, row.Status, row.There)
			}
			return nil
		}}.answer(t, document{})
	}
}
