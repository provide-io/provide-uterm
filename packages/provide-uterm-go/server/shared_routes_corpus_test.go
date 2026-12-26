//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package server

import (
	"encoding/json"
	"net/http"
	"net/url"
	"os"
	"regexp"
	"strings"
	"testing"
)

// TestSharedRoutesCorpus replays apiroutes_golden: this server has the routes that
// it shares with the Worker, and they take the names that those take.
func TestSharedRoutesCorpus(t *testing.T) {
	raw, err := os.ReadFile("../../provide-uterm-ts/testdata/apiroutes_golden.json")
	if err != nil {
		t.Fatal(err)
	}
	var corpus struct {
		Routes []struct{ Method, Template string }
		// Operation is null for a request that no route takes.
		Matches []struct {
			Method, Path string
			Operation    *string
		}
	}
	if err := json.Unmarshal(raw, &corpus); err != nil || len(corpus.Routes) == 0 || len(corpus.Matches) == 0 {
		t.Fatalf("%d routes, %d requests, %v", len(corpus.Routes), len(corpus.Matches), err)
	}
	ts := newTestServer(t, nil)
	const refusal = `{"detail":"invalid route path parameters"}`
	shapes := map[string][]*regexp.Regexp{}
	for _, route := range corpus.Routes {
		if route.Template == "/api/pam-events" {
			continue // This server sends those to a relay, and is none.
		}
		request, _ := http.NewRequest(route.Method, regexp.MustCompile(`\{\w+\}`).ReplaceAllString(route.Template, "x1"), nil)
		if _, pattern := ts.srv.routes.Handler(request); pattern != route.Method+" "+route.Template {
			t.Errorf("%s %s is served by %q", route.Method, route.Template, pattern)
		}
		shapes[route.Method] = append(shapes[route.Method],
			regexp.MustCompile("^"+regexp.MustCompile(`\{\w+\}`).ReplaceAllString(route.Template, "[^/]+")+"$"))
	}
	for _, row := range corpus.Matches {
		if !strings.HasPrefix(row.Path, "/") || row.Method == "" {
			continue // no request to a server
		}
		// A path that has the form of a route is refused for its parameters.
		wanted := false
		for _, shape := range shapes[row.Method] {
			wanted = wanted || row.Operation == nil && shape.MatchString(row.Path)
		}
		answer := ts.do(row.Method, (&url.URL{Path: row.Path}).EscapedPath(), "{}", adminHeaders())
		refused := answer.Code == http.StatusUnprocessableEntity && strings.TrimSpace(answer.Body.String()) == refusal
		if refused != wanted {
			t.Errorf("%s %.60q: %d %s", row.Method, row.Path, answer.Code, answer.Body)
		}
	}
}
