//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package server

import (
	"io"
	"net/http"
	"net/http/httptest"
	"strings"
	"testing"

	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/bodylimit"
)

// TestBodyLengthsCorpus replays jsonnesting_golden § lengths for the server.
func TestBodyLengthsCorpus(t *testing.T) {
	var longest int
	decodeCorpus(t, "jsonnesting", "max_body_bytes", &longest)
	if longest != bodylimit.MaxBodyBytes {
		t.Fatalf("a body may be %d long, want %d", bodylimit.MaxBodyBytes, longest)
	}
	var rows []struct {
		App, Method, Path, Before, After string
		Bytes, Status                    int
		Declared                         bool
		Who                              *string
		Answer                           map[string]any
	}
	decodeCorpus(t, "jsonnesting", "lengths", &rows)
	ts := newTestServer(t, nil)
	ts.reg.add("s1", "admin1", "public")
	server := httptest.NewServer(ts.srv.Handler())
	defer server.Close()
	for _, row := range rows {
		if row.App != "server" {
			continue
		}
		body := row.Before + strings.Repeat("a", row.Bytes-len(row.Before)-len(row.After)) + row.After
		request, _ := http.NewRequest(row.Method, server.URL+row.Path, io.MultiReader(strings.NewReader(body)))
		if row.Declared {
			request.ContentLength = int64(row.Bytes)
		}
		request.Header.Set("Content-Type", "application/json")
		if row.Who != nil {
			for name, value := range adminHeaders() {
				request.Header.Set(name, value)
			}
		}
		answer, err := http.DefaultClient.Do(request)
		if err != nil {
			t.Fatal(err)
		}
		said, _ := io.ReadAll(answer.Body)
		_ = answer.Body.Close()
		if answer.StatusCode != row.Status || row.Answer != nil && string(said) != `{"detail":"request body too large"}` {
			t.Errorf("%s %s, %d bytes, declared %v, who %v: %d %.200s, want %d",
				row.Method, row.Path, row.Bytes, row.Declared, row.Who != nil, answer.StatusCode, said, row.Status)
		}
	}
}

// TestNestingDoorsCorpus replays those of jsonnesting_golden § doors that are routes.
func TestNestingDoorsCorpus(t *testing.T) {
	var rows []struct {
		Door, Method, Path, Before, After string
		Lists                             int
		Result, Malformed                 any
	}
	decodeCorpus(t, "jsonnesting", "doors", &rows)
	ts := newTestServer(t, nil)
	ts.reg.add("s1", "admin1", "public")
	for _, row := range rows {
		if row.Method == "" || row.Door == "body_pam_event" {
			continue
		}
		for body, want := range map[string]any{nesting(row.Lists): row.Result, "[": row.Malformed} {
			if got := ts.do(row.Method, row.Path, row.Before+body+row.After, adminHeaders()); float64(got.Code) != want {
				t.Errorf("%s, %d lists: %d %s, want %v", row.Door, row.Lists, got.Code, got.Body.String(), want)
			}
		}
	}
}
