//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package cli

import (
	"context"
	"encoding/json"
	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/sharedcorpus"
	"net/http"
	"net/http/httptest"
	"os"
	"path/filepath"
	"strings"
	"testing"
)

func TestResolveWSEndpoint(t *testing.T) {
	// Absolute endpoints pass through unchanged.
	if got := resolveWSEndpoint("https://x", "wss://host/tunnel"); got != "wss://host/tunnel" {
		t.Fatalf("absolute endpoint mutated: %q", got)
	}
	// Relative + https → wss.
	if got := resolveWSEndpoint("https://warp.example/", "/tunnel/abc"); got != "wss://warp.example/tunnel/abc" {
		t.Fatalf("https rewrite = %q", got)
	}
	// Relative + http → ws.
	if got := resolveWSEndpoint("http://127.0.0.1:8780", "/t"); got != "ws://127.0.0.1:8780/t" {
		t.Fatalf("http rewrite = %q", got)
	}
}

func TestResolvedTunnelID(t *testing.T) {
	if id := (tunnelInfo{TunnelID: "a"}).resolvedTunnelID(); id != "a" {
		t.Fatalf("tunnel_id preferred: %q", id)
	}
	if id := (tunnelInfo{SessionID: "s"}).resolvedTunnelID(); id != "s" {
		t.Fatalf("session_id fallback: %q", id)
	}
	if id := (tunnelInfo{}).resolvedTunnelID(); id != "" {
		t.Fatalf("empty when neither set: %q", id)
	}
}

func TestExpandUser(t *testing.T) {
	home, err := os.UserHomeDir()
	if err != nil {
		t.Skip("no home dir")
	}
	if got := expandUser("~"); got != home {
		t.Fatalf("~ = %q, want %q", got, home)
	}
	if got := expandUser("~/x/y"); got != filepath.Join(home, "x/y") {
		t.Fatalf("~/x/y = %q", got)
	}
	if got := expandUser("/abs/path"); got != "/abs/path" {
		t.Fatalf("absolute path mutated: %q", got)
	}
	if got := expandUser("~user/notme"); got != "~user/notme" {
		t.Fatalf("~user should be left alone: %q", got)
	}
}

func TestReadTunnelToken(t *testing.T) {
	if tok := readTunnelToken("inline", "/whatever"); tok != "inline" {
		t.Fatalf("inline token should win: %q", tok)
	}
	if tok := readTunnelToken("", ""); tok != "" {
		t.Fatalf("empty file → empty token: %q", tok)
	}
	if tok := readTunnelToken("", "/no/such/file/xyz"); tok != "" {
		t.Fatalf("missing file → empty token: %q", tok)
	}
	dir := t.TempDir()
	p := filepath.Join(dir, "tok")
	if err := os.WriteFile(p, []byte("  secret \n"), 0o600); err != nil {
		t.Fatal(err)
	}
	if tok := readTunnelToken("", p); tok != "secret" {
		t.Fatalf("file token = %q, want trimmed 'secret'", tok)
	}
}

func TestTunnelRegistrationCorpus(t *testing.T) {
	raw, err := os.ReadFile(filepath.Join(sharedcorpus.RepoRoot(t), "spec", "tunnel_registration.json"))
	if err != nil {
		t.Fatal(err)
	}
	var rows []struct {
		Body    string
		Padding int
		Accept  bool
	}
	if err := json.Unmarshal(raw, &rows); err != nil || len(rows) != 9 {
		t.Fatalf("registration corpus: %d rows, %v", len(rows), err)
	}
	for _, row := range rows {
		srv := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, _ *http.Request) {
			_, _ = w.Write([]byte(row.Body + strings.Repeat(" ", row.Padding)))
		}))
		_, err := createTunnel(context.Background(), srv.URL, nil, "", "ua")
		srv.Close()
		if (err == nil) != row.Accept {
			t.Errorf("%q with %d extra bytes: %v", row.Body, row.Padding, err)
		}
	}
}

func TestTunnelRegistrationRefusal(t *testing.T) {
	for _, row := range []struct{ body, detail string }{
		{"no\x1b[2J\nthanks", "no[2Jthanks"},
		{strings.Repeat("x", 2049), strings.Repeat("x", 2048)},
		{strings.Repeat("x", 65537), ""},
	} {
		srv := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, _ *http.Request) { w.WriteHeader(403); _, _ = w.Write([]byte(row.body)) }))
		_, err := createTunnel(context.Background(), srv.URL, nil, "", "ua")
		srv.Close()
		if err == nil || err.Error() != "tunnel creation failed (HTTP 403): "+row.detail {
			t.Errorf("incorrect detail for %d bytes", len(row.body))
		}
	}
}
