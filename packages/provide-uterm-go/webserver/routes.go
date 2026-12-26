//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package webserver

import (
	"bytes"
	"encoding/json"
	"net/http"
	"slices"
	"strings"
)

// WriteJSON answers with v as JSON, and nothing behind it.
func WriteJSON(w http.ResponseWriter, status int, v any) {
	w.Header().Set("Content-Type", "application/json")
	w.WriteHeader(status)
	var text bytes.Buffer
	enc := json.NewEncoder(&text)
	enc.SetEscapeHTML(false)
	_ = enc.Encode(v)
	// A write that fails means that the client has gone, and nothing more can be done.
	_, _ = w.Write(bytes.TrimSuffix(text.Bytes(), []byte("\n")))
}

// Routes serves the routes of mux, and has the two refusals that mux makes by itself, of a
// path that is in no route and of a method that its route does not take, answered as JSON
// like every other one: {"detail": "Not Found"} and {"detail": "Method Not Allowed"}, where
// net/http writes plain text.
//
// Which of the two it is, and the Allow header, stays with net/http: the handler that it
// would have run is run against a recorder. Only [http.ServeMux.ServeHTTP] fills in what
// [http.Request.PathValue] reads, so that a request with a route goes there.
//
// A GET route takes no HEAD, as in the reference: only files do, whose patterns end in a
// slash.
func Routes(mux *http.ServeMux) http.Handler {
	return http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		h, pattern := mux.Handler(r)
		if r.Method == http.MethodHead && strings.HasPrefix(pattern, "GET ") && !strings.HasSuffix(pattern, "/") {
			// A method that nobody takes: what there is comes back in Allow.
			none := r.Clone(r.Context())
			none.Method = "-"
			h, pattern = mux.Handler(none)
		}
		if pattern != "" {
			mux.ServeHTTP(w, r)
			return
		}
		verdict := &verdictOnly{header: http.Header{}, status: http.StatusNotFound}
		h.ServeHTTP(verdict, r)
		if allow := verdict.header.Get("Allow"); allow != "" {
			asked := r.Clone(r.Context())
			asked.Method = http.MethodGet
			methods := strings.Split(allow, ", ")
			if _, file := mux.Handler(asked); !strings.HasSuffix(file, "/") {
				methods = slices.DeleteFunc(methods, func(method string) bool { return method == http.MethodHead })
			}
			w.Header().Set("Allow", strings.Join(methods, ", "))
		}
		WriteJSON(w, verdict.status, map[string]any{"detail": http.StatusText(verdict.status)})
	})
}

// verdictOnly keeps the status and the headers of an answer, and drops its text.
type verdictOnly struct {
	header http.Header
	status int
}

func (v *verdictOnly) Header() http.Header            { return v.header }
func (v *verdictOnly) WriteHeader(status int)         { v.status = status }
func (v *verdictOnly) Write(text []byte) (int, error) { return len(text), nil }
