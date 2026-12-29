//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package manager

import (
	"encoding/json"
	"net/http"
	"net/http/httptest"
	"os"
	"strings"
	"testing"
)

// TestRouteAccessCorpus walks the manager's own routes without credentials: each
// answers as routeaccess_golden.json § manager says, and one that is not in it
// refuses. (The reference's two sockets are not among them; this manager has none.)
func TestRouteAccessCorpus(t *testing.T) {
	var rows []struct {
		Method, Path string
		Status       int
	}
	raw, err := os.ReadFile("../../provide-uterm-ts/testdata/routeaccess_golden.json")
	if err != nil {
		t.Fatal(err)
	}
	var corpus map[string]json.RawMessage
	if err := json.Unmarshal(raw, &corpus); err != nil {
		t.Fatal(err)
	}
	if err := json.Unmarshal(corpus["manager"], &rows); err != nil || len(rows) == 0 {
		t.Fatalf("%d rows, %v", len(rows), err)
	}
	wanted := map[string]int{}
	for _, row := range rows {
		wanted[row.Method+" "+row.Path] = row.Status
	}
	config := DefaultManagerConfig()
	config.LogDir, config.TimeseriesDir, config.StateFile = t.TempDir(), t.TempDir(), ""
	srv, handler, err := CreateManagerApp(config, AppOptions{Getenv: func(name string) string {
		if name == config.AuthTokenEnvVar {
			return "a-token-of-the-manager" // pragma: allowlist secret
		}
		return ""
	}})
	if err != nil {
		t.Fatal(err)
	}
	for _, example := range srv.routes.Examples("agent_001") {
		want, known := wanted[example.Pattern]
		if !known {
			want = http.StatusUnauthorized
		}
		for _, headers := range []http.Header{{}, {"Connection": {"Upgrade"}, "Upgrade": {"websocket"}}} {
			request := httptest.NewRequest(example.Method, example.Path, strings.NewReader("{}"))
			request.Header = headers
			answer := httptest.NewRecorder()
			handler.ServeHTTP(answer, request)
			if answer.Code != want {
				t.Errorf("%s with %v: %d, want %d", example.Pattern, headers, answer.Code, want)
			}
		}
	}
}
