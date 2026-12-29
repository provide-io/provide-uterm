//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package cli

import (
	"encoding/json"
	"os"
	"strings"
	"testing"

	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/server"
	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/serverauth"
	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/sharedcorpus"
)

// identityCorpus is a section of security_identity_golden.json, recorded from the
// reference by packages/provide-uterm-ts/testdata/gen_security_identity_golden.py.
func identityCorpus(t *testing.T, section string, into any) {
	t.Helper()
	raw, err := os.ReadFile(sharedcorpus.Path(t, "security_identity_golden.json"))
	if err != nil {
		t.Fatal(err)
	}
	var corpus map[string]json.RawMessage
	if err := json.Unmarshal(raw, &corpus); err != nil {
		t.Fatal(err)
	}
	if err := json.Unmarshal(corpus[section], into); err != nil {
		t.Fatalf("%s: %v", section, err)
	}
}

// TestAuthModesCorpus replays security_identity_golden.json § auth_modes: what a
// server answers in the modes that know nobody but who has an API key.
func TestAuthModesCorpus(t *testing.T) {
	var rows []struct {
		Mode    string
		Headers map[string]string
		Status  int
	}
	identityCorpus(t, "auth_modes", &rows)
	if len(rows) == 0 {
		t.Fatal("there are no rows")
	}
	for _, row := range rows {
		var keys *serverauth.ApiKeyStore
		got := proof{
			seam: func(deps *server.Deps) { keys = deps.APIKeys },
			ask: func(s *provenServer) any {
				raw, _, err := keys.CreateForTenant("t1", "corpus", serverauth.NewSet("admin"), nil)
				if err != nil {
					t.Fatal(err)
				}
				headers := map[string]string{}
				for name, value := range row.Headers {
					headers[name] = strings.ReplaceAll(value, "{key}", raw)
				}
				return s.do(ask{path: sessionsPath, anonymous: true, header: headers}).status
			},
		}.answer(t, inAuth(document{"mode": row.Mode, "api_keys_enabled": true}))
		if got != row.Status {
			t.Errorf("%s with %v: %v, want %d", row.Mode, row.Headers, got, row.Status)
		}
	}
}
