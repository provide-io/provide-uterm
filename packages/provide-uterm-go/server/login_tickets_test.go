//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package server

import (
	"context"
	"encoding/json"
	"net/http"
	"net/http/httptest"
	"strings"
	"sync"
	"sync/atomic"
	"testing"
	"time"

	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/serverauth"
	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/serverconfig"
)

func TestLoginTicketStoreValidation(t *testing.T) {
	if _, err := NewLoginTicketStoreWithConfig(0, 10, nil); err == nil {
		t.Fatal("expected error for zero ttl")
	}
	if _, err := NewLoginTicketStoreWithConfig(-time.Second, 10, nil); err == nil {
		t.Fatal("expected error for negative ttl")
	}
	if _, err := NewLoginTicketStoreWithConfig(time.Second, 0, nil); err == nil {
		t.Fatal("expected error for zero maxEntries")
	}
	store := NewLoginTicketStore()
	if _, err := store.Issue("   "); err == nil {
		t.Fatal("expected error for empty token")
	}
	if tok, ok := store.Consume(""); ok || tok != "" {
		t.Fatalf("empty consume = (%q, %v), want (\"\", false)", tok, ok)
	}
}

func TestLoginTicketStoreIssueConsumeExpiryEviction(t *testing.T) {
	now := time.Unix(1_700_000_000, 0)
	clock := func() time.Time { return now }

	store, err := NewLoginTicketStoreWithConfig(120*time.Second, 3, clock)
	if err != nil {
		t.Fatalf("NewLoginTicketStoreWithConfig: %v", err)
	}
	if store.TTL() != 120*time.Second {
		t.Fatalf("TTL = %v, want 120s", store.TTL())
	}

	// Issue 4 tickets into a capacity-3 store -> oldest (t1) must be evicted.
	t1, err := store.Issue("tok-1")
	if err != nil {
		t.Fatalf("Issue t1: %v", err)
	}
	if len(t1) != 43 {
		t.Fatalf("expected 43-char base64url ticket for 32 random bytes, got len=%d (%q)", len(t1), t1)
	}
	t2, _ := store.Issue("tok-2")
	t3, _ := store.Issue("tok-3")
	t4, _ := store.Issue("tok-4")

	if store.Len() != 3 {
		t.Fatalf("Len = %d, want 3", store.Len())
	}
	if _, ok := store.Consume(t1); ok {
		t.Fatal("expected oldest ticket t1 to be evicted")
	}
	// t2 valid once, then single-use rejected on second consume.
	got, ok := store.Consume(t2)
	if !ok || got != "tok-2" {
		t.Fatalf("Consume(t2) = (%q, %v), want (\"tok-2\", true)", got, ok)
	}
	if _, ok := store.Consume(t2); ok {
		t.Fatal("reused ticket t2 should be rejected")
	}

	// Advance clock past TTL -> remaining tickets expire.
	now = now.Add(120 * time.Second)
	if _, ok := store.Consume(t3); ok {
		t.Fatal("expired ticket t3 should be rejected")
	}
	if _, ok := store.Consume(t4); ok {
		t.Fatal("expired ticket t4 should be rejected")
	}
	if store.Len() != 0 {
		t.Fatalf("Len after expiry = %d, want 0", store.Len())
	}
}

func TestLoginTicketStoreConcurrentConsume(t *testing.T) {
	store := NewLoginTicketStore()
	ticket, err := store.Issue("secret-token")
	if err != nil {
		t.Fatalf("Issue: %v", err)
	}
	var wins atomic.Int32
	var wg sync.WaitGroup
	for i := 0; i < 32; i++ {
		wg.Add(1)
		go func() {
			defer wg.Done()
			if tok, ok := store.Consume(ticket); ok {
				if tok != "secret-token" {
					t.Errorf("unexpected token %q", tok)
				}
				wins.Add(1)
			}
		}()
	}
	wg.Wait()
	if wins.Load() != 1 {
		t.Fatalf("concurrent Consume wins = %d, want exactly 1", wins.Load())
	}
}

func TestIsLoopbackPeerAndRequest(t *testing.T) {
	loopbackHosts := []string{
		"127.0.0.1", "127.0.1.9", "127.255.255.254",
		"::1", "[::1]", "::ffff:127.0.0.1", "localhost", "LOCALHOST",
	}
	for _, h := range loopbackHosts {
		if !IsLoopbackPeer(h) {
			t.Errorf("IsLoopbackPeer(%q) = false, want true", h)
		}
	}
	nonLoopbackHosts := []string{
		"", "   ", "192.0.2.1", "10.0.0.1", "8.8.8.8", "example.com", "2001:db8::1",
	}
	for _, h := range nonLoopbackHosts {
		if IsLoopbackPeer(h) {
			t.Errorf("IsLoopbackPeer(%q) = true, want false", h)
		}
	}

	if IsLoopbackRequest(nil) {
		t.Fatal("IsLoopbackRequest(nil) should be false")
	}

	req := httptest.NewRequest(http.MethodGet, "/auth/ticket", http.NoBody)
	req.RemoteAddr = ""
	if IsLoopbackRequest(req) {
		t.Fatal("missing peer must not count as loopback")
	}
	req.RemoteAddr = "127.0.0.1:54321"
	if !IsLoopbackRequest(req) {
		t.Fatal("expected 127.0.0.1:54321 without proxy headers to be loopback")
	}

	reqXFF := req.Clone(context.Background())
	reqXFF.Header.Set("X-Forwarded-For", "127.0.0.1")
	if IsLoopbackRequest(reqXFF) {
		t.Fatal("expected X-Forwarded-For request to be rejected as non-loopback")
	}

	reqFwd := req.Clone(context.Background())
	reqFwd.Header.Set("Forwarded", "for=127.0.0.1")
	if IsLoopbackRequest(reqFwd) {
		t.Fatal("expected Forwarded request to be rejected as non-loopback")
	}

	reqV6 := httptest.NewRequest(http.MethodGet, "/auth/ticket", http.NoBody)
	reqV6.RemoteAddr = "[::1]:54321"
	if !IsLoopbackRequest(reqV6) {
		t.Fatal("expected [::1]:54321 to be loopback")
	}

	reqRemote := httptest.NewRequest(http.MethodGet, "/auth/ticket", http.NoBody)
	reqRemote.RemoteAddr = "192.0.2.50:54321"
	if IsLoopbackRequest(reqRemote) {
		t.Fatal("expected 192.0.2.50:54321 to be non-loopback")
	}
}

// bearerFakeAuth authenticates requests carrying Authorization: Bearer valid-tok
// or Cookie uterm_token=valid-tok.
type bearerFakeAuth struct {
	expectedToken string
	cookieName    string
}

func (a bearerFakeAuth) Authenticate(_ context.Context, req *serverauth.Request) (*serverauth.Principal, error) {
	if authz := req.Headers["Authorization"]; strings.TrimSpace(strings.TrimPrefix(authz, "Bearer ")) == a.expectedToken && strings.HasPrefix(authz, "Bearer ") {
		return &serverauth.Principal{SubjectID: "dev-user", Roles: serverauth.NewSet("admin")}, nil
	}
	cn := a.cookieName
	if cn == "" {
		cn = "uterm_token"
	}
	if req.Cookies[cn] == a.expectedToken {
		return &serverauth.Principal{SubjectID: "dev-user", Roles: serverauth.NewSet("admin")}, nil
	}
	return serverauth.AnonymousPrincipal(), nil
}

func doLoopback(ts *testServer, method, target, remoteAddr string, headers map[string]string) *httptest.ResponseRecorder {
	req := httptest.NewRequest(method, target, http.NoBody)
	req.RemoteAddr = remoteAddr
	for k, v := range headers {
		req.Header.Set(k, v)
	}
	rec := httptest.NewRecorder()
	ts.srv.Handler().ServeHTTP(rec, req)
	return rec
}

func TestLoginTicketHTTPFlow(t *testing.T) {
	now := time.Unix(1_700_000_000, 0)
	store, err := NewLoginTicketStoreWithConfig(120*time.Second, 16, func() time.Time { return now })
	if err != nil {
		t.Fatalf("NewLoginTicketStoreWithConfig: %v", err)
	}
	ts := newTestServer(t, func(cfg *serverconfig.UtermServerConfig, deps *Deps) {
		deps.Auth = bearerFakeAuth{expectedToken: "my-secret-jwt", cookieName: "custom_uterm_token"}
		deps.LoginTickets = store
		cfg.Auth.TokenCookie = "custom_uterm_token"
	})

	// 1. POST /auth/ticket from non-loopback -> 403
	rec := doLoopback(ts, http.MethodPost, "/auth/ticket", "192.0.2.10:1234", map[string]string{
		"Authorization": "Bearer my-secret-jwt",
	})
	if rec.Code != http.StatusForbidden {
		t.Fatalf("non-loopback POST /auth/ticket = %d, want 403", rec.Code)
	}

	// 2. POST /auth/ticket from loopback with X-Forwarded-For -> 403
	rec = doLoopback(ts, http.MethodPost, "/auth/ticket", "127.0.0.1:1234", map[string]string{
		"Authorization":   "Bearer my-secret-jwt",
		"X-Forwarded-For": "127.0.0.1",
	})
	if rec.Code != http.StatusForbidden {
		t.Fatalf("forwarded POST /auth/ticket = %d, want 403", rec.Code)
	}

	// 3. POST /auth/ticket without Bearer -> 401
	rec = doLoopback(ts, http.MethodPost, "/auth/ticket", "127.0.0.1:1234", nil)
	if rec.Code != http.StatusUnauthorized {
		t.Fatalf("unauthenticated POST /auth/ticket = %d, want 401", rec.Code)
	}

	// 4. POST /auth/ticket with wrong Bearer -> 401
	rec = doLoopback(ts, http.MethodPost, "/auth/ticket", "127.0.0.1:1234", map[string]string{
		"Authorization": "Bearer wrong-token",
	})
	if rec.Code != http.StatusUnauthorized {
		t.Fatalf("bad-bearer POST /auth/ticket = %d, want 401", rec.Code)
	}

	// 5. POST /auth/ticket with valid Bearer from loopback -> 200
	rec = doLoopback(ts, http.MethodPost, "/auth/ticket", "127.0.0.1:1234", map[string]string{
		"Authorization": "Bearer my-secret-jwt",
	})
	if rec.Code != http.StatusOK {
		t.Fatalf("valid POST /auth/ticket = %d (%s), want 200", rec.Code, rec.Body.String())
	}
	var minted struct {
		Ticket    string `json:"ticket"`
		URL       string `json:"url"`
		ExpiresIn int    `json:"expires_in"`
	}
	if err := json.Unmarshal(rec.Body.Bytes(), &minted); err != nil {
		t.Fatalf("unmarshal mint response: %v", err)
	}
	if minted.Ticket == "" || minted.URL != "/app/?ticket="+minted.Ticket || minted.ExpiresIn != 120 {
		t.Fatalf("unexpected mint payload: %+v", minted)
	}

	// 6. Non-loopback GET /app/?ticket=<t> -> 403 WITHOUT consuming ticket!
	rec = doLoopback(ts, http.MethodGet, minted.URL, "198.51.100.5:4444", nil)
	if rec.Code != http.StatusForbidden {
		t.Fatalf("non-loopback GET /app/?ticket = %d, want 403", rec.Code)
	}

	// 7. Forwarded GET /app/?ticket=<t> -> 403 WITHOUT consuming ticket!
	rec = doLoopback(ts, http.MethodGet, minted.URL, "127.0.0.1:4444", map[string]string{
		"Forwarded": "for=127.0.0.1",
	})
	if rec.Code != http.StatusForbidden {
		t.Fatalf("forwarded GET /app/?ticket = %d, want 403", rec.Code)
	}

	// 8. Loopback GET /app/?ticket=<t> -> 303 redirect to /app/ + HttpOnly SameSite=Strict cookie!
	rec = doLoopback(ts, http.MethodGet, minted.URL, "127.0.0.1:4444", nil)
	if rec.Code != http.StatusSeeOther {
		t.Fatalf("valid GET /app/?ticket = %d (%s), want 303", rec.Code, rec.Body.String())
	}
	if loc := rec.Header().Get("Location"); loc != "/app/" {
		t.Fatalf("Location = %q, want /app/", loc)
	}
	cookies := rec.Result().Cookies()
	var authCookie *http.Cookie
	for _, c := range cookies {
		if c.Name == "custom_uterm_token" {
			authCookie = c
			break
		}
	}
	if authCookie == nil {
		t.Fatalf("missing custom_uterm_token cookie in %+v", cookies)
	}
	if authCookie.Value != "my-secret-jwt" || !authCookie.HttpOnly || authCookie.SameSite != http.SameSiteStrictMode || authCookie.Path != "/" {
		t.Fatalf("unexpected cookie attributes: %+v", authCookie)
	}

	// 9. Reusing the same ticket -> 401
	rec = doLoopback(ts, http.MethodGet, minted.URL, "127.0.0.1:4444", nil)
	if rec.Code != http.StatusUnauthorized {
		t.Fatalf("reused GET /app/?ticket = %d, want 401", rec.Code)
	}

	// 10. GET /auth/ticket?ticket=<t2> also works, and expired ticket -> 401
	t2, err := ts.srv.LoginTickets().Issue("my-secret-jwt")
	if err != nil {
		t.Fatalf("Issue t2: %v", err)
	}
	rec = doLoopback(ts, http.MethodGet, "/auth/ticket?ticket="+t2, "[::1]:4444", nil)
	if rec.Code != http.StatusSeeOther {
		t.Fatalf("valid GET /auth/ticket = %d, want 303", rec.Code)
	}

	t3, _ := ts.srv.LoginTickets().Issue("my-secret-jwt")
	now = now.Add(121 * time.Second)
	rec = doLoopback(ts, http.MethodGet, "/auth/ticket?ticket="+t3, "127.0.0.1:4444", nil)
	if rec.Code != http.StatusUnauthorized {
		t.Fatalf("expired GET /auth/ticket = %d, want 401", rec.Code)
	}
}

func TestLoginTicketDefaultClockCookieAndMount(t *testing.T) {
	for mount, target := range map[string]string{"panel/": "/panel/", "/": "/"} {
		t.Run(mount, func(t *testing.T) {
			store, err := NewLoginTicketStoreWithConfig(time.Minute, 1, nil)
			if err != nil {
				t.Fatal(err)
			}
			srv := &Server{cfg: &serverconfig.UtermServerConfig{}, loginTickets: store}
			srv.cfg.UI.AppPath = mount
			ticket, err := store.Issue("fixture")
			if err != nil {
				t.Fatal(err)
			}
			req := httptest.NewRequest(http.MethodGet, target+"?ticket="+ticket, http.NoBody)
			req.RemoteAddr = "127.0.0.1:1234"
			rec := httptest.NewRecorder()
			srv.loopbackTicketMiddleware(http.NotFoundHandler()).ServeHTTP(rec, req)
			if rec.Code != http.StatusSeeOther || rec.Header().Get("Location") != target {
				t.Fatalf("exchange returned %d, location %q", rec.Code, rec.Header().Get("Location"))
			}
			resp := rec.Result()
			defer func() { _ = resp.Body.Close() }()
			cookies := resp.Cookies()
			if len(cookies) != 1 || cookies[0].Name != "uterm_token" || !cookies[0].HttpOnly || store.Len() != 0 {
				t.Fatal("expected a single-use exchange with the default HTTP-only cookie")
			}
		})
	}
}
