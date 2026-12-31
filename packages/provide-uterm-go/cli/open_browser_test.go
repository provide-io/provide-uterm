//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package cli

import (
	"bytes"
	"encoding/json"
	"net/http"
	"net/http/httptest"
	"os"
	"path/filepath"
	"strings"
	"testing"
)

func TestOpenCommandNoBrowserAndBrowserHook(t *testing.T) {
	var gotAuth string
	srv := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		if r.Method != http.MethodPost || r.URL.Path != "/auth/ticket" {
			http.Error(w, "unexpected route", http.StatusNotFound)
			return
		}
		gotAuth = r.Header.Get("Authorization")
		w.Header().Set("Content-Type", "application/json")
		_ = json.NewEncoder(w).Encode(map[string]any{
			"ticket":     "abc123",
			"url":        "/app/?ticket=abc123",
			"expires_in": 120,
		})
	}))
	defer srv.Close()

	var opened []string
	origOpen := openBrowserFunc
	t.Cleanup(func() { openBrowserFunc = origOpen })
	openBrowserFunc = func(u string) error {
		opened = append(opened, u)
		return nil
	}

	// With --no-browser: prints URL, does NOT invoke browser hook.
	var out, errw bytes.Buffer
	code := Execute([]string{"open", "--url", srv.URL, "--token", "tok-xyz", "--no-browser"}, &out, &errw)
	if code != 0 {
		t.Fatalf("open --no-browser exit = %d, stderr=%q", code, errw.String())
	}
	wantURL := srv.URL + "/app/?ticket=abc123"
	if strings.TrimSpace(out.String()) != wantURL {
		t.Fatalf("stdout = %q, want %q", strings.TrimSpace(out.String()), wantURL)
	}
	if gotAuth != "Bearer tok-xyz" {
		t.Fatalf("Authorization = %q, want Bearer tok-xyz", gotAuth)
	}
	if len(opened) != 0 {
		t.Fatalf("expected browser not to be opened with --no-browser, got %v", opened)
	}

	// Without --no-browser: invokes browser hook with the minted URL.
	out.Reset()
	errw.Reset()
	code = Execute([]string{"open", "--url", srv.URL, "--token", "tok-xyz"}, &out, &errw)
	if code != 0 {
		t.Fatalf("open exit = %d, stderr=%q", code, errw.String())
	}
	if len(opened) != 1 || opened[0] != wantURL {
		t.Fatalf("opened = %v, want [%q]", opened, wantURL)
	}
}

func TestOpenCommandReadsDevTokenFromEnvPath(t *testing.T) {
	tokFile := filepath.Join(t.TempDir(), "dev_token")
	if err := os.WriteFile(tokFile, []byte("from-dev-file\n"), 0o600); err != nil {
		t.Fatalf("write dev token: %v", err)
	}
	t.Setenv("UTERM_DEV_TOKEN_PATH", tokFile)

	var gotAuth string
	srv := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		gotAuth = r.Header.Get("Authorization")
		w.Header().Set("Content-Type", "application/json")
		_ = json.NewEncoder(w).Encode(map[string]any{"url": "/app/?ticket=t99"})
	}))
	defer srv.Close()

	var out, errw bytes.Buffer
	code := Execute([]string{"open", "--url", srv.URL, "--no-browser"}, &out, &errw)
	if code != 0 {
		t.Fatalf("open exit = %d, stderr=%q", code, errw.String())
	}
	if gotAuth != "Bearer from-dev-file" {
		t.Fatalf("Authorization = %q, want Bearer from-dev-file", gotAuth)
	}
}

func TestOpenCommandErrors(t *testing.T) {
	// Missing dev token and no --token flag
	t.Setenv("UTERM_DEV_TOKEN_PATH", filepath.Join(t.TempDir(), "missing"))
	var out, errw bytes.Buffer
	if code := Execute([]string{"open", "--no-browser"}, &out, &errw); code == 0 {
		t.Fatal("expected failure when no dev token exists")
	}
	if !strings.Contains(errw.String(), "no dev token found") {
		t.Fatalf("unexpected stderr: %q", errw.String())
	}

	// Non-loopback URL rejected
	out.Reset()
	errw.Reset()
	if code := Execute([]string{"open", "--url", "https://example.com", "--token", "tok", "--no-browser"}, &out, &errw); code == 0 {
		t.Fatal("expected failure for non-loopback URL")
	}
	if !strings.Contains(errw.String(), "loopback") {
		t.Fatalf("unexpected stderr: %q", errw.String())
	}

	// Server returns HTTP 401
	srv401 := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, _ *http.Request) {
		http.Error(w, `{"detail":"authentication required"}`, http.StatusUnauthorized)
	}))
	defer srv401.Close()

	out.Reset()
	errw.Reset()
	if code := Execute([]string{"open", "--url", srv401.URL, "--token", "bad", "--no-browser"}, &out, &errw); code == 0 {
		t.Fatal("expected failure on HTTP 401")
	}
	if !strings.Contains(errw.String(), "HTTP 401") {
		t.Fatalf("unexpected stderr: %q", errw.String())
	}

	// Server returns empty url in JSON
	srvEmpty := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, _ *http.Request) {
		w.Header().Set("Content-Type", "application/json")
		_, _ = w.Write([]byte(`{"ticket":"x"}`))
	}))
	defer srvEmpty.Close()

	out.Reset()
	errw.Reset()
	if code := Execute([]string{"open", "--url", srvEmpty.URL, "--token", "tok", "--no-browser"}, &out, &errw); code == 0 {
		t.Fatal("expected failure when response missing url")
	}
	if !strings.Contains(errw.String(), "missing ticket url") {
		t.Fatalf("unexpected stderr: %q", errw.String())
	}
}

func TestOpenURLContract(t *testing.T) {
	data, err := os.ReadFile("../../provide-uterm-ts/testdata/open_golden.json")
	if err != nil {
		t.Fatal(err)
	}
	var cases struct {
		Bases []string `json:"invalid_bases"`
		Paths []string `json:"invalid_paths"`
	}
	if err = json.Unmarshal(data, &cases); err != nil {
		t.Fatal(err)
	}
	for _, base := range cases.Bases {
		if _, err := requestLoginTicket(base, "test", nil); err == nil || !strings.Contains(err.Error(), "loopback") {
			t.Errorf("expected invalid base: %v", err)
		}
	}
	for _, path := range cases.Paths {
		srv := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, _ *http.Request) {
			_ = json.NewEncoder(w).Encode(map[string]string{"url": path})
		}))
		_, err := requestLoginTicket(srv.URL, "test", srv.Client())
		srv.Close()
		if err == nil {
			t.Error("expected invalid ticket path")
		}
	}
}
