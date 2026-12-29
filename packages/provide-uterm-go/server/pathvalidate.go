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

// idRule is what the reference says that a session's, a worker's or a profile's id may be,
// and idPattern the same with what a word is there.
const idRule = `^[\w\-]+$`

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

// requireID validates a path id, writing a 422 and returning false on mismatch.
func requireID(w http.ResponseWriter, r *http.Request, name string) bool {
	a := asked{r: r}
	a.id(name)
	return !a.refused(w)
}
