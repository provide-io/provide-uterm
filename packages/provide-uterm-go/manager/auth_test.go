//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package manager

import (
	"cmp"
	"encoding/json"
	"net/http"
	"net/http/httptest"
	"os"
	"strings"
	"testing"
)

func wrapProbe(mw *AuthMiddleware) (http.Handler, *bool) {
	called := false
	inner := http.HandlerFunc(func(w http.ResponseWriter, _ *http.Request) {
		called = true
		w.WriteHeader(http.StatusOK)
	})
	return mw.Wrap(inner), &called
}

func newMW() *AuthMiddleware {
	return &AuthMiddleware{
		token:          "secret",
		publicPaths:    map[string]struct{}{"/dashboard": {}},
		publicPrefixes: []string{"/static/"},
	}
}

// TestAuthCorpus replays manager_auth_golden.json: which token opens what, and
// where a request carries it. One that is not ASCII is wrong like any other.
func TestAuthCorpus(t *testing.T) {
	type tokens struct {
		Enforce   bool `json:"enforce_per_agent"`
		HasSecret bool `json:"has_secret"`
		Token     string
		Method    string
		Path      string
		Want      bool `json:"authorized"`
	}
	raw, err := os.ReadFile("../../provide-uterm-ts/testdata/manager_auth_golden.json")
	if err != nil {
		t.Fatal(err)
	}
	var corpus struct {
		Secret   string
		Operator string `json:"operator_token"`
		Fleet    string `json:"fleet_token"`
		Derived  []struct {
			Secret, Token string
			AgentID       string `json:"agent_id"`
		}
		Routes []struct {
			Method, Path string
			AgentID      *string `json:"agent_id"`
		}
		Authorized []tokens
		NoFleet    []tokens `json:"no_fleet_token"`
		Extracted  []struct {
			Name  string
			Scope struct {
				Type, Method string
				Query        string `json:"query_string"`
				Headers      [][2]string
			}
			Token string
			Pass  bool `json:"pass_through"`
		}
	}
	if err := json.Unmarshal(raw, &corpus); err != nil {
		t.Fatal(err)
	}
	if len(corpus.Derived) == 0 || len(corpus.Routes) == 0 || len(corpus.Authorized) == 0 || len(corpus.NoFleet) == 0 || len(corpus.Extracted) == 0 {
		t.Fatal("no rows")
	}
	for _, row := range corpus.Derived {
		if got := deriveAgentToken(row.Secret, row.AgentID); got != row.Token {
			t.Errorf("%+v: %s", row, got)
		}
	}
	for _, row := range corpus.Routes {
		if id, ok := extractSelfReportAgentID(row.Path, row.Method); ok != (row.AgentID != nil) || ok && id != *row.AgentID {
			t.Errorf("%s %s: %q, %t", row.Method, row.Path, id, ok)
		}
	}
	presented := map[string]string{
		"the operator token":                     corpus.Operator,
		"the fleet token":                        corpus.Fleet,
		"this agent's own derived token":         deriveAgentToken(corpus.Secret, "agent-1"),
		"a derived token":                        deriveAgentToken(corpus.Secret, "agent-1"),
		"another agent's derived token":          deriveAgentToken(corpus.Secret, "agent-2"),
		"a token derived under the wrong secret": deriveAgentToken("other-secret", "agent-1"),
		"no token at all":                        "",
		"nothing":                                "",
		"a token that is nearly the operator's":  corpus.Operator + " ",
		"the operator token in capitals":         strings.ToUpper(corpus.Operator),
		"a token that is not ASCII":              "résumé",
	}
	check := func(mw *AuthMiddleware, row tokens) {
		t.Helper()
		token, known := presented[row.Token]
		if got := mw.isAuthorized(token, row.Path, row.Method); !known || got != row.Want {
			t.Errorf("%+v: %t", row, got)
		}
	}
	for _, row := range corpus.Authorized {
		mw := &AuthMiddleware{token: corpus.Operator, workerToken: &corpus.Fleet, enforcePerAgent: row.Enforce}
		if row.HasSecret {
			mw.workerSecret = &corpus.Secret
		}
		check(mw, row)
	}
	for _, row := range corpus.NoFleet {
		row.Method, row.Path = "POST", "/agent/agent-1/status"
		check(&AuthMiddleware{token: corpus.Operator}, row)
	}
	for _, row := range corpus.Extracted {
		r := httptest.NewRequest(cmp.Or(row.Scope.Method, "GET"), "/x?"+row.Scope.Query, nil)
		for _, header := range row.Scope.Headers {
			r.Header.Set(header[0], header[1])
		}
		if row.Scope.Type == "websocket" {
			r.Header.Set("Upgrade", "websocket")
		}
		if token, pass := extractRequestToken(r); token != row.Token || pass != row.Pass {
			t.Errorf("%s: %q, %t", row.Name, token, pass)
		}
	}
}

func TestAuthPublicAndOptions(t *testing.T) {
	h, called := wrapProbe(newMW())
	for _, tc := range []struct{ method, path string }{
		{"GET", "/dashboard"},
		{"GET", "/static/app.js"},
		{"OPTIONS", "/agents"},
	} {
		*called = false
		rec := httptest.NewRecorder()
		h.ServeHTTP(rec, httptest.NewRequest(tc.method, tc.path, nil))
		if !*called {
			t.Fatalf("%s %s should pass through", tc.method, tc.path)
		}
	}
}

func TestAuthBearerAndXApiToken(t *testing.T) {
	h, called := wrapProbe(newMW())
	for _, hdr := range []map[string]string{
		{"Authorization": "Bearer secret"},
		{"X-Api-Token": "secret"},
	} {
		*called = false
		req := httptest.NewRequest("GET", "/agents", nil)
		for k, v := range hdr {
			req.Header.Set(k, v)
		}
		rec := httptest.NewRecorder()
		h.ServeHTTP(rec, req)
		if !*called {
			t.Fatalf("expected auth pass for %v", hdr)
		}
	}
}

func TestAuthRejected(t *testing.T) {
	h, called := wrapProbe(newMW())
	req := httptest.NewRequest("GET", "/agents", nil)
	req.Header.Set("Authorization", "Bearer wrong")
	rec := httptest.NewRecorder()
	h.ServeHTTP(rec, req)
	if *called || rec.Code != 401 {
		t.Fatalf("expected 401, got %d called=%v", rec.Code, *called)
	}
	// No header at all.
	*called = false
	rec = httptest.NewRecorder()
	h.ServeHTTP(rec, httptest.NewRequest("GET", "/agents", nil))
	if *called || rec.Code != 401 {
		t.Fatalf("no-header: %d", rec.Code)
	}
}

func TestAuthWorkerSelfReportTokens(t *testing.T) {
	secret := "fleet" // pragma: allowlist secret
	wt := secret
	mw := &AuthMiddleware{token: "op", workerToken: &wt, workerSecret: &secret}
	h, called := wrapProbe(mw)
	// Per-agent derived token accepted on self-report path.
	derived := deriveAgentToken(secret, "agent_001")
	req := httptest.NewRequest("POST", "/agent/agent_001/status", nil)
	req.Header.Set("Authorization", "Bearer "+derived)
	rec := httptest.NewRecorder()
	h.ServeHTTP(rec, req)
	if !*called {
		t.Fatal("derived token should be accepted")
	}
	// Raw fleet token accepted when enforcement off.
	*called = false
	req = httptest.NewRequest("POST", "/agent/agent_001/register", nil)
	req.Header.Set("Authorization", "Bearer "+secret)
	rec = httptest.NewRecorder()
	h.ServeHTTP(rec, req)
	if !*called {
		t.Fatal("raw fleet token should be accepted (enforcement off)")
	}
	// Worker token rejected on an operator route.
	*called = false
	req = httptest.NewRequest("GET", "/agents", nil)
	req.Header.Set("Authorization", "Bearer "+secret)
	rec = httptest.NewRecorder()
	h.ServeHTTP(rec, req)
	if *called || rec.Code != 401 {
		t.Fatalf("worker token must be rejected on operator route: %d", rec.Code)
	}
}

func TestAuthEnforcePerAgentRejectsRaw(t *testing.T) {
	secret := "fleet" // pragma: allowlist secret
	wt := secret
	mw := &AuthMiddleware{token: "op", workerToken: &wt, workerSecret: &secret, enforcePerAgent: true}
	h, called := wrapProbe(mw)
	req := httptest.NewRequest("POST", "/agent/agent_001/status", nil)
	req.Header.Set("Authorization", "Bearer "+secret)
	rec := httptest.NewRecorder()
	h.ServeHTTP(rec, req)
	if *called || rec.Code != 401 {
		t.Fatalf("raw fleet token should be rejected under enforcement: %d", rec.Code)
	}
}

func TestSetupAuthLoopbackAndTokens(t *testing.T) {
	cfg := DefaultManagerConfig()
	// No token, loopback → skip (nil, nil).
	mw, err := SetupAuth(&cfg, cfg.AuthTokenEnvVar, func(string) string { return "" })
	if err != nil || mw != nil {
		t.Fatalf("loopback skip: mw=%v err=%v", mw, err)
	}
	// No token, non-loopback → error.
	cfg.Host = "0.0.0.0"
	if _, err := SetupAuth(&cfg, cfg.AuthTokenEnvVar, func(string) string { return "" }); err == nil {
		t.Fatal("non-loopback without token must error")
	}
	// Opt-out allows unauthenticated.
	mw, err = SetupAuth(&cfg, cfg.AuthTokenEnvVar, func(k string) string {
		if k == allowUnauthEnvVar {
			return "1"
		}
		return ""
	})
	if err != nil || mw != nil {
		t.Fatalf("opt-out: mw=%v err=%v", mw, err)
	}
	// Token present → middleware installed.
	mw, err = SetupAuth(&cfg, cfg.AuthTokenEnvVar, func(k string) string {
		if k == cfg.AuthTokenEnvVar {
			return "tok"
		}
		return ""
	})
	if err != nil || mw == nil {
		t.Fatalf("token present: mw=%v err=%v", mw, err)
	}
}

func TestIsLoopbackBind(t *testing.T) {
	for _, h := range []string{"127.0.0.1", "localhost", "::1", " LOCALHOST "} {
		if !isLoopbackBind(h) {
			t.Fatalf("%q should be loopback", h)
		}
	}
	for _, h := range []string{"", "0.0.0.0", "10.0.0.5"} {
		if isLoopbackBind(h) {
			t.Fatalf("%q should not be loopback", h)
		}
	}
}

// TestStartsCorpus replays manager_auth_golden § starts: without a token, a manager
// starts only on an address that nobody else can reach.
func TestStartsCorpus(t *testing.T) {
	raw, err := os.ReadFile("../../provide-uterm-ts/testdata/manager_auth_golden.json")
	if err != nil {
		t.Fatal(err)
	}
	var corpus struct {
		Starts []struct {
			Name, Host string
			Token      *string
			OptOut     *string `json:"allow_unauthenticated"`
			Start      string
		}
	}
	if err := json.Unmarshal(raw, &corpus); err != nil {
		t.Fatal(err)
	}
	if len(corpus.Starts) == 0 {
		t.Fatal("no starts")
	}
	for _, row := range corpus.Starts {
		cfg := DefaultManagerConfig()
		cfg.Host, cfg.LogDir, cfg.TimeseriesDir = row.Host, t.TempDir(), t.TempDir()
		_, handler, err := CreateManagerApp(cfg, AppOptions{Getenv: func(name string) string {
			for given, value := range map[string]*string{cfg.AuthTokenEnvVar: row.Token, allowUnauthEnvVar: row.OptOut} {
				if name == given && value != nil {
					return *value
				}
			}
			return ""
		}})
		got := "refused"
		if err == nil {
			rec := httptest.NewRecorder()
			handler.ServeHTTP(rec, httptest.NewRequest(http.MethodGet, "http://localhost/agents", nil))
			got = map[int]string{http.StatusOK: "open", http.StatusUnauthorized: "authenticated"}[rec.Code]
		}
		if got != row.Start {
			t.Errorf("%s: %q is %s, want %s (%v)", row.Name, row.Host, got, row.Start, err)
		}
	}
}
