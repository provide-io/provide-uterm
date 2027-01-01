//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package cli

import (
	"bytes"
	"encoding/json"
	"errors"
	"io"
	"net/http"
	"net/http/httptest"
	"os"
	"os/exec"
	"path/filepath"
	"slices"
	"strings"
	"testing"

	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/sharedcorpus"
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
	origStart := startBrowser
	t.Cleanup(func() { startBrowser = origStart })
	startBrowser = func(cmd *exec.Cmd) error {
		opened = append(opened, cmd.Args[len(cmd.Args)-1])
		return exec.ErrNotFound // The CLI should still print the URL.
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

	reader, writer := io.Pipe()
	_ = reader.Close()
	defer func() { _ = writer.Close() }()
	if code := Execute([]string{"open", "--url", srv.URL, "--token", "tok-xyz"}, writer, &errw); code != 1 || len(opened) != 0 {
		t.Fatalf("failed output should return 1 without launching the browser, got %d", code)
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
	var cases struct {
		Bases []string `json:"invalid_bases"`
		Paths []string `json:"invalid_paths"`
	}
	sharedcorpus.Read(t, "open", &cases)
	if len(cases.Bases) == 0 || len(cases.Paths) == 0 {
		t.Fatal("expected invalid bases and paths in the open corpus")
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

func TestOpenBrowserCommand(t *testing.T) {
	const target = "http://127.0.0.1:8780/app/?ticket=fixture"
	for platform, want := range map[string][]string{
		"darwin":  {"open", target},
		"windows": {"rundll32", "url.dll,FileProtocolHandler", target},
		"linux":   {"xdg-open", target},
	} {
		if got := browserCommand(platform, target); !slices.Equal(got, want) {
			t.Errorf("browser command for %s = %q, want %q", platform, got, want)
		}
	}
}

type offlineTicketTransport struct{}

func (offlineTicketTransport) RoundTrip(*http.Request) (*http.Response, error) {
	return nil, errors.New("fixture offline")
}

func TestOpenTicketTransportFailures(t *testing.T) {
	client := &http.Client{Transport: offlineTicketTransport{}}
	if got, err := requestLoginTicket(DefaultOpenURL, "fixture", client); got != "" || err == nil || !strings.Contains(err.Error(), "cannot reach server") {
		t.Fatalf("unavailable server: got %q, %v", got, err)
	}

	srv := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		if r.URL.Path != "/auth/ticket" {
			t.Error("client followed a ticket redirect")
			w.WriteHeader(http.StatusNotFound)
			return
		}
		http.Redirect(w, r, "/other", http.StatusTemporaryRedirect)
	}))
	defer srv.Close()
	if got, err := requestLoginTicket(srv.URL, "fixture", srv.Client()); got != "" || err == nil || !strings.Contains(err.Error(), "HTTP 307") {
		t.Fatalf("redirect: got %q, %v", got, err)
	}
}

func TestOpenInvalidTicketBody(t *testing.T) {
	for _, body := range []string{"not json", strings.Repeat(" ", 4097) + `{"url":"/app/"}`} {
		srv := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, _ *http.Request) {
			_, _ = io.WriteString(w, body)
		}))
		got, err := requestLoginTicket(srv.URL, "fixture", srv.Client())
		srv.Close()
		if got != "" || err == nil || !strings.Contains(err.Error(), "invalid") {
			t.Fatalf("invalid body of length %d returned %q, %v", len(body), got, err)
		}
	}
}
