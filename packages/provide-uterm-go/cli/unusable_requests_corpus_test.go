//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package cli

import (
	"context"
	"encoding/json"
	"fmt"
	"net/http"
	"net/http/httptest"
	"os"
	"path/filepath"
	"reflect"
	"strings"
	"testing"

	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/sharedcorpus"
)

type doRequest func(method, target, body string) *httptest.ResponseRecorder

// headerServer is the packaged server, and requests to it as the admin alice.
func headerServer(t *testing.T) (*serverBundle, doRequest) {
	t.Helper()
	dir := t.TempDir()
	path := filepath.Join(dir, "server.toml")
	config := fmt.Sprintf(`
[auth]
mode = "header"
header_mode_acknowledged = true
api_keys_enabled = true # pragma: allowlist secret
worker_bearer_token = %q

[profiles]
directory = %q

[recording]
store_type = "null"
`, strings.Repeat("w", 40), filepath.Join(dir, "profiles"))
	if err := os.WriteFile(path, []byte(config), 0o600); err != nil {
		t.Fatal(err)
	}
	bundle, err := buildServer(t.Context(), path, "", 0, "")
	if err != nil {
		t.Fatal(err)
	}
	t.Cleanup(func() { _ = bundle.engine.Close(context.Background()) })
	bundle.srv.MarkReady()

	do := func(method, target, body string) *httptest.ResponseRecorder {
		req := httptest.NewRequest(method, target, strings.NewReader(body))
		req.Header.Set("Content-Type", "application/json")
		req.RemoteAddr = "127.0.0.1:1"
		req.Header.Set("X-Uterm-Principal", "alice")
		req.Header.Set("X-Uterm-Role", "admin")
		req.Header.Set("X-Uterm-Tenant", "acme")
		rec := httptest.NewRecorder()
		bundle.srv.Handler().ServeHTTP(rec, req)
		return rec
	}
	return bundle, do
}

// TestUnusableRequestsCorpus replays security_requests_golden.json against the
// whole server holding one stopped session, s1: a request no handler can use is
// a 422 that says why, and it changes nothing.
func TestUnusableRequestsCorpus(t *testing.T) {
	raw, err := os.ReadFile(sharedcorpus.Path(t, "security_requests_golden.json"))
	if err != nil {
		t.Fatal(err)
	}
	var corpus struct {
		Rows []struct {
			Name, Method, Path string
			Body, Detail       *string
			Status             int
			Sessions           []string
		} `json:"unusable"`
	}
	if err := json.Unmarshal(raw, &corpus); err != nil {
		t.Fatal(err)
	}
	if len(corpus.Rows) == 0 {
		t.Fatal("unusable has no rows")
	}
	bundle, do := headerServer(t)
	for _, def := range bundle.registry.ListWithDefinitions(t.Context()) {
		if err := bundle.registry.DeleteSession(t.Context(), def.Definition.SessionID); err != nil {
			t.Fatal(err)
		}
	}
	// A session that stopped long ago, and a fan-out group of it.
	var group struct {
		ID string `json:"group_id"`
	}
	seed := func() {
		if rec := do("POST", "/api/sessions", `{"session_id": "s1"}`); rec.Code != http.StatusOK {
			t.Fatalf("%d %s", rec.Code, rec.Body.String())
		}
		stopped := 1.0
		bundle.registry.entries["s1"].stoppedAt = &stopped
		rec := do("POST", "/api/fanout/groups", `{"name": "g", "worker_ids": ["s1"]}`)
		if err := json.Unmarshal(rec.Body.Bytes(), &group); err != nil || group.ID == "" {
			t.Fatalf("%d %s", rec.Code, rec.Body.String())
		}
	}
	seed()
	for _, row := range corpus.Rows {
		if strings.HasPrefix(row.Path, "/api/profiles") {
			continue // the packaged server has no profile store; replayed in package server
		}
		body := ""
		if row.Body != nil {
			body = *row.Body
		}
		rec := do(row.Method, strings.Replace(row.Path, "{group}", group.ID, 1), body)
		var answer map[string]any
		_ = json.Unmarshal(rec.Body.Bytes(), &answer)
		if rec.Code != row.Status || row.Detail != nil && answer["detail"] != *row.Detail {
			t.Errorf("%s: %d %s", row.Name, rec.Code, rec.Body.String())
		}
		sessions := []string{}
		for _, item := range bundle.registry.ListWithDefinitions(t.Context()) {
			sessions = append(sessions, item.Definition.SessionID)
		}
		if !reflect.DeepEqual(sessions, row.Sessions) {
			t.Errorf("%s: left %v, want %v", row.Name, sessions, row.Sessions)
		}
		if len(sessions) == 0 {
			seed()
		}
	}
}

// Who connects owns the session, and it carries the tags that were asked for.
func TestQuickConnectKeepsOwnerAndTags(t *testing.T) {
	_, do := headerServer(t)
	rec := do("POST", "/api/connect", `{"connector_type": "shell", "tags": ["x", " y "]}`)
	var answer struct {
		Owner, Visibility string
		Tags              []string
	}
	if err := json.Unmarshal(rec.Body.Bytes(), &answer); err != nil || rec.Code != http.StatusOK ||
		answer.Owner != "alice" || answer.Visibility != "private" || !reflect.DeepEqual(answer.Tags, []string{"x", "y"}) {
		t.Fatalf("%d %s", rec.Code, rec.Body.String())
	}
}

// The mode of a session is spelled exactly, wherever one is named.
func TestAModeIsSpelledExactly(t *testing.T) {
	_, do := headerServer(t)
	for mode, status := range map[string]int{
		`"open"`: 200, `"hijack"`: 200, `" open"`: 422, `"open\n"`: 422, `"Open"`: 422, `""`: 422, `7`: 422,
	} {
		if rec := do("POST", "/api/connect", `{"connector_type":"shell","input_mode":`+mode+`}`); rec.Code != status {
			t.Errorf("%s: %d %s", mode, rec.Code, rec.Body)
		}
	}
}
