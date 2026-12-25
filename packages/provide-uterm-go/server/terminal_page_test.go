//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package server

import (
	"net/http"
	"net/http/httptest"
	"os"
	"path/filepath"
	"strings"
	"testing"
)

// The command that serves the page has the tests of what it holds
// (cli/proxy_page_test.go); these are of the handler's own edges.
func TestTerminalPage(t *testing.T) {
	dir := t.TempDir()
	if _, ok := TerminalPage(dir, "t", "/ws"); ok {
		t.Fatal("a directory without a build has no page")
	}
	for name, text := range map[string]string{
		"vanilla-manifest.json": `{"src/terminal.ts": {"file": "terminal-A.js"}}`,
		"terminal-A.js":         "script",
	} {
		if err := os.WriteFile(filepath.Join(dir, name), []byte(text), 0o600); err != nil {
			t.Fatalf("write: %v", err)
		}
	}
	page, ok := TerminalPage(dir, "a <b>", "/ws")
	if !ok {
		t.Fatal("a build of the terminal has a page")
	}
	for path, want := range map[string]struct {
		code int
		body string
	}{
		"/":                     {http.StatusOK, "<title>a &lt;b&gt;</title>"},
		"/static/terminal-A.js": {http.StatusOK, "script"},
		"/static/gone.js":       {http.StatusNotFound, ""},
		"/static/":              {http.StatusNotFound, ""},
		"/terminal-A.js":        {http.StatusNotFound, ""},
	} {
		rec := httptest.NewRecorder()
		page.ServeHTTP(rec, httptest.NewRequest(http.MethodGet, path, http.NoBody))
		if rec.Code != want.code || !strings.Contains(rec.Body.String(), want.body) {
			t.Errorf("%s = %d %q", path, rec.Code, rec.Body.String())
		}
	}
}
