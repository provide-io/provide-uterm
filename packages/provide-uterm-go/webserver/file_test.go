//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package webserver

import (
	"net/http"
	"net/http/httptest"
	"os"
	"path/filepath"
	"regexp"
	"strings"
	"testing"
	"time"
)

var made = regexp.MustCompile(`boundary=(\w+)`)

// TestServeFile asks for the parts of a file of ten bytes.
func TestServeFile(t *testing.T) {
	path := filepath.Join(t.TempDir(), "file")
	if err := os.WriteFile(path, []byte("0123456789"), 0o600); err != nil {
		t.Fatal(err)
	}
	changed := time.Unix(1700000000, 500000000)
	if err := os.Chtimes(path, changed, changed); err != nil {
		t.Fatal(err)
	}
	ask := func(asked, unless string) (*httptest.ResponseRecorder, string) {
		req := httptest.NewRequest(http.MethodGet, "/", nil)
		req.Header.Set("Range", asked)
		req.Header.Set("If-Range", unless)
		rec := httptest.NewRecorder()
		if err := ServeFile(rec, req, path, "text/x", "é a.txt"); err != nil {
			t.Fatal(err)
		}
		body := rec.Body.String()
		if between := made.FindStringSubmatch(rec.Header().Get("Content-Type")); between != nil {
			body = regexp.MustCompile(between[1]).ReplaceAllString(body, "B")
		}
		return rec, body
	}
	whole, _ := ask("", "")
	for _, c := range []struct {
		asked, unless string
		status        int
		body, part    string
	}{
		{"", "", 200, "0123456789", ""},
		{"bytes=2-4", whole.Header().Get("Etag"), 206, "234", "bytes 2-4/10"},
		{"bytes=2-4", whole.Header().Get("Last-Modified"), 206, "234", "bytes 2-4/10"},
		{"bytes=2-4", "W/" + whole.Header().Get("Etag"), 200, "0123456789", ""},
		{"bytes=-3", "", 206, "789", "bytes 7-9/10"},
		{"bytes=-99999999999999999999", "", 206, "0123456789", "bytes 0-9/10"},
		{"bytes=7-99999999999999999999", "", 206, "789", "bytes 7-9/10"},
		{"bytes=x-2,2-x,-x,5,3-", "", 206, "3456789", "bytes 3-9/10"},
		{"bytes=6-7,0-1,1-2", "", 206, "--B\r\nContent-Type: text/x\r\nContent-Range: bytes 0-2/10\r\n\r\n012\r\n" +
			"--B\r\nContent-Type: text/x\r\nContent-Range: bytes 6-7/10\r\n\r\n67\r\n--B--", ""},
		{"bytes=99999999999999999999-", "", 416, "", "bytes */10"},
		{"bytes=10-", "", 416, "", "bytes */10"},
		{"bytes=5-4", "", 400, "Range header: start must be less than end", ""},
		{"bytes=", "", 400, "Range header: range must be requested", ""},
		{"bytes", "", 400, "Malformed range header.", ""},
		{"items=1-2", "", 400, "Only support bytes range", ""},
		{"bytes=" + strings.Repeat(",", 100), "", 200, "0123456789", ""},
	} {
		got, body := ask(c.asked, c.unless)
		if got.Code != c.status || body != c.body || got.Header().Get("Content-Range") != c.part {
			t.Errorf("%s: %d %q %v", c.asked, got.Code, body, got.Header())
		}
	}
	if said := whole.Header().Get("Content-Disposition"); said != "attachment; filename*=utf-8''%C3%A9%20a.txt" {
		t.Error(said)
	}

	if said := attachment("recorded.jsonl"); said != `attachment; filename="recorded.jsonl"` {
		t.Error(said)
	}
	for _, path := range []string{path + "x", filepath.Dir(path)} {
		rec := httptest.NewRecorder()
		if ServeFile(rec, httptest.NewRequest(http.MethodGet, "/", nil), path, "text/x", "a") == nil || len(rec.Header()) > 0 {
			t.Errorf("%s was served", path)
		}
	}
}
