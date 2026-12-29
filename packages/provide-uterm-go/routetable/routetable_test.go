//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package routetable

import (
	"net/http"
	"net/http/httptest"
	"slices"
	"testing"
)

func TestEveryPatternMatchesItsExamples(t *testing.T) {
	table := New()
	handler := http.HandlerFunc(func(http.ResponseWriter, *http.Request) {})
	table.Handle("GET /files/", handler)
	table.HandleFunc("GET /{$}", handler)
	table.HandleFunc("POST /worker/{id}/hijack/{lease}", handler)
	table.HandleFunc("/socket/{id}/{rest...}", handler)
	want := []Example{
		{"GET /files/", "GET", "/files/"},
		{"GET /{$}", "GET", "/"},
		{"POST /worker/{id}/hijack/{lease}", "POST", "/worker/n1/hijack/n1"},
	}
	for _, method := range []string{"GET", "POST", "PUT", "PATCH", "DELETE"} {
		want = append(want, Example{"/socket/{id}/{rest...}", method, "/socket/n1/n1"})
	}
	got := table.Examples("n1")
	if !slices.Equal(got, want) {
		t.Errorf("got %q\nwant %q", got, want)
	}
	for _, example := range got {
		if !table.Registered(example.Pattern) || table.Registered("GET /never-registered") {
			t.Fatal("only registered patterns may be used as route labels")
		}
		if _, pattern := table.Handler(httptest.NewRequest(example.Method, example.Path, nil)); pattern != example.Pattern {
			t.Errorf("%s %s is served by %q, not %q", example.Method, example.Path, pattern, example.Pattern)
		}
	}
}
