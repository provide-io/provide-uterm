//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package server

import (
	"net/http"
	"regexp"
	"strings"

	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/screen"
)

// idPattern is the `^[\w\-]+$` path-param constraint FastAPI applies to
// session/worker/profile ids.
var idPattern = regexp.MustCompile(`^[` + screen.PydanticWord + `\-]+$`)

// hijackIDPattern is the `^[0-9a-f\-]{1,64}$` constraint on hijack ids.
var hijackIDPattern = regexp.MustCompile(`^[0-9a-f\-]{1,64}$`)

// What the parameters of the routes shared with the Worker may be. A session is named
// by a person, in any script; every other id is one that a server made. Port of
// api_routes._PARAMETER_PATTERNS.
var (
	sessionName = regexp.MustCompile(`^[` + screen.PyWord + `\-]{1,200}$`)
	madeID      = regexp.MustCompile(`^[A-Za-z0-9_-]{1,64}$`)
)

// shared is authenticated for a route shared with the Worker, whose parameters have to
// be what those may be. Port of the path check of route_defs._route_guard.
func (s *Server) shared(next http.HandlerFunc) http.HandlerFunc {
	return s.authenticated(func(w http.ResponseWriter, r *http.Request) {
		for name, allowed := range map[string]*regexp.Regexp{
			"session_id": sessionName, "profile_id": madeID, "tunnel_id": madeID, "webhook_id": madeID,
		} {
			if strings.Contains(r.Pattern, "{"+name+"}") && !allowed.MatchString(r.PathValue(name)) {
				detailError(w, http.StatusUnprocessableEntity, "invalid route path parameters")
				return
			}
		}
		next(w, r)
	})
}

// validID reports whether v satisfies the standard id path constraint.
func validID(v string) bool { return idPattern.MatchString(v) }

// write422PathParam writes the FastAPI list-shaped 422 for a path param that
// violated its pattern constraint.
func write422PathParam(w http.ResponseWriter, name string) {
	writeJSON(w, http.StatusUnprocessableEntity, map[string]any{
		"detail": []map[string]any{{
			"loc":  []string{"path", name},
			"msg":  "String should match pattern '^[\\w\\-]+$'",
			"type": "string_pattern_mismatch",
		}},
	})
}

// requireID validates a path id, writing a 422 and returning false on mismatch.
func requireID(w http.ResponseWriter, name, value string) bool {
	if !validID(value) {
		write422PathParam(w, name)
		return false
	}
	return true
}
