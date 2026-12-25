//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package manager

import (
	"net/http"
	"net/http/httptest"
	"slices"
	"strings"
	"testing"
)

// publicRoutes is everything that somebody without the manager's token may ask
// for: nothing. A new route has to refuse them too, or be listed here.
var publicRoutes []string

// Every route refuses a caller without credentials, unless it is listed as
// public.
func TestOnlyPublicRoutesAnswerWithoutCredentials(t *testing.T) {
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
	var open []string
	for _, example := range srv.routes.Examples("agent_001") {
		for _, headers := range []http.Header{{}, {"Connection": {"Upgrade"}, "Upgrade": {"websocket"}}} {
			request := httptest.NewRequest(example.Method, example.Path, strings.NewReader("{}"))
			request.Header = headers
			answer := httptest.NewRecorder()
			handler.ServeHTTP(answer, request)
			if answer.Code != http.StatusUnauthorized && !slices.Contains(open, example.Pattern) {
				open = append(open, example.Pattern)
			}
		}
	}
	if !slices.Equal(open, publicRoutes) {
		t.Errorf("answered without credentials: %q, listed as public: %q", open, publicRoutes)
	}
}
