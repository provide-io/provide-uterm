//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package cli

import (
	"encoding/json"
	"io"
	"net/http"
	"net/http/httptest"
	"os"
	"path/filepath"
	"strconv"
	"testing"
	"time"

	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/server"
	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/serverauth"
	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/sharedcorpus"
)

// knowsVera is an identity provider that knows one login, the token vera.
func knowsVera(t *testing.T) string {
	idp := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		body, _ := io.ReadAll(r.Body)
		var question struct {
			Headers map[string]string
			Nonce   string
		}
		if json.Unmarshal(body, &question) != nil || question.Headers["authorization"] != "Bearer vera" {
			w.WriteHeader(http.StatusForbidden)
			return
		}
		said, _ := json.Marshal(document{"subject_id": "vera", "roles": []any{"viewer"}, "nonce": question.Nonce})
		now := strconv.FormatInt(time.Now().Unix(), 10)
		w.Header().Set("X-Uterm-Timestamp", now)
		w.Header().Set("X-Uterm-Signature", sign(proofKey, string(said), now))
		_, _ = w.Write(said)
	}))
	t.Cleanup(idp.Close)
	return idp.URL
}

// TestMetricsRoutesCorpus replays metricsroutes_golden: both metrics routes need a
// login, however the server knows its callers.
func TestMetricsRoutesCorpus(t *testing.T) {
	raw, err := os.ReadFile(sharedcorpus.Path(t, "metricsroutes_golden.json"))
	if err != nil {
		t.Fatal(err)
	}
	var corpus struct {
		Rows []struct {
			Mode         string
			APIKeys      bool `json:"api_keys"`
			Caller, Path string
			Status       int
		}
	}
	if err := json.Unmarshal(raw, &corpus); err != nil || len(corpus.Rows) == 0 {
		t.Fatalf("%d rows, %v", len(corpus.Rows), err)
	}
	t.Setenv(devTokenPathEnv, filepath.Join(t.TempDir(), "dev_token"))
	idp := knowsVera(t)
	servers := map[string]document{
		"jwt": {}, "dev_token": {}, "api_key": {}, "header": {"header_mode_acknowledged": true},
		"webhook": {"identity_provider": "webhook", "webhook_idp_url": idp, "webhook_idp_secret": proofKey},
	}
	bearer := func(token string) map[string]string { return map[string]string{"Authorization": "Bearer " + token} }
	replayed := 0
	for mode, settings := range servers {
		for _, enabled := range []bool{true, false} {
			var keys *serverauth.ApiKeyStore
			proof{
				seam: func(deps *server.Deps) { keys = deps.APIKeys },
				ask: func(s *provenServer) any {
					key, _, err := keys.CreateForTenant("acme", "monitoring", serverauth.NewSet("viewer"), nil)
					if err != nil {
						t.Fatal(err)
					}
					login := bearer(token(document{"sub": "vera", "roles": []any{"viewer"}}))
					switch mode {
					case "dev_token":
						login = bearer(s.devToken)
					case "header":
						login = map[string]string{"X-Uterm-Principal": "vera", "X-Uterm-Role": "viewer"}
					case "webhook":
						login = bearer("vera")
					}
					callers := map[string]map[string]string{
						"nobody": {}, "a login": login,
						"a made-up token":                  bearer("nobody.knows.it"),
						"a made-up key":                    {"X-API-Key": "nobody-knows-it"}, // pragma: allowlist secret
						"a viewer's key":                   {"X-API-Key": key},
						"a viewer's key as a bearer token": bearer(key),
					}
					for _, row := range corpus.Rows {
						if row.Mode != mode || enabled != row.APIKeys {
							continue
						}
						replayed++
						headers, known := callers[row.Caller]
						got := s.do(ask{path: row.Path, anonymous: true, header: headers}).status
						if !known || got != row.Status {
							t.Errorf("%s, keys %v, %s, %s: %d, want %d", mode, enabled, row.Caller, row.Path, got, row.Status)
						}
					}
					return nil
				},
			}.answer(t, inAuth(over(document{"mode": mode, "api_keys_enabled": enabled}, settings)))
		}
	}
	if replayed != len(corpus.Rows) {
		t.Errorf("%d rows of %d were replayed", replayed, len(corpus.Rows))
	}
}
