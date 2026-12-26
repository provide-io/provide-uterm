//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package webserver

import (
	"net/http"
	"net/http/httptest"
	"testing"
)

func TestRoutes(t *testing.T) {
	mux := http.NewServeMux()
	says := func(text string) http.HandlerFunc {
		return func(w http.ResponseWriter, r *http.Request) {
			WriteJSON(w, http.StatusOK, text+r.PathValue("id"))
		}
	}
	mux.HandleFunc("GET /things/{id}", says("<a> "))
	mux.HandleFunc("DELETE /things/{id}", says("gone "))
	mux.HandleFunc("GET /files/", says("file"))
	mux.HandleFunc("/any", says("any"))
	routes := Routes(mux)
	for _, c := range []struct {
		method, path string
		status       int
		allow, body  string
	}{
		{"GET", "/things/7", 200, "", `"<a> 7"`},
		{"DELETE", "/things/7", 200, "", `"gone 7"`},
		{"PUT", "/things/7", 405, "DELETE, GET", `{"detail":"Method Not Allowed"}`},
		{"HEAD", "/things/7", 405, "DELETE, GET", `{"detail":"Method Not Allowed"}`},
		{"HEAD", "/files/a", 200, "", `"file"`},
		{"POST", "/files/a", 405, "GET, HEAD", `{"detail":"Method Not Allowed"}`},
		{"HEAD", "/any", 200, "", `"any"`},
		{"GET", "/nothing", 404, "", `{"detail":"Not Found"}`},
		{"HEAD", "/nothing", 404, "", `{"detail":"Not Found"}`},
	} {
		rec := httptest.NewRecorder()
		routes.ServeHTTP(rec, httptest.NewRequest(c.method, c.path, nil))
		if rec.Code != c.status || rec.Header().Get("Allow") != c.allow || rec.Body.String() != c.body ||
			rec.Header().Get("Content-Type") != "application/json" {
			t.Errorf("%s %s: %d %v %s", c.method, c.path, rec.Code, rec.Header(), rec.Body)
		}
	}
}
