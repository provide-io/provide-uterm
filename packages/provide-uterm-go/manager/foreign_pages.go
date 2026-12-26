//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package manager

import (
	"net/http"
	"regexp"
	"strings"
)

// hostRe is what a Host header may be: name, name:port, [address] or [address]:port.
var hostRe = regexp.MustCompile(`^(?:\[([^\]]*)\]|([^:]*))(?::[0-9]*)?$`)

// normalizedOrigin is an origin as two are compared: no slash at its end, and no case.
func normalizedOrigin(origin string) string {
	return strings.ToLower(strings.TrimRight(origin, "/"))
}

// isThisMachine reports whether a Host header names this machine, and no name that is
// only pointed at it.
func isThisMachine(host string) bool {
	match := hostRe.FindStringSubmatch(host)
	return match != nil && isLoopbackBind(match[1]+match[2])
}

// admitsAnybodyHere reports whether being on this machine is all it takes: no token is
// set, and nobody said that others may come.
func admitsAnybodyHere(tokenEnvVar string, getenv func(string) string) bool {
	return strings.TrimSpace(getenv(tokenEnvVar)) == "" && !truthyEnv(getenv(allowUnauthEnvVar))
}

// refuseForeignPages lets through what no page of a foreign site sent. A browser sends a
// request to this machine for any page, and names the page's origin with it.
//
// With onlyThisMachine a request has to be for a name of this machine: without a token,
// being here is all that lets somebody in, and a site whose name is pointed at this
// machine has its pages ask from it. Port of ForeignPageGate.
func refuseForeignPages(allowedOrigins []string, onlyThisMachine bool, next http.Handler) http.Handler {
	allowed := map[string]bool{}
	for _, origin := range allowedOrigins {
		allowed[normalizedOrigin(origin)] = true
	}
	logger := getLogger("provide.uterm.manager.foreign_pages")
	return http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		if refusal := foreignPage(r, allowed, onlyThisMachine); refusal != "" {
			logger.Warn("foreign_page_refused", "reason", refusal, "path", r.URL.Path)
			jsonError(w, http.StatusForbidden, refusal)
			return
		}
		next.ServeHTTP(w, r)
	})
}

// foreignPage is what is wrong with a request, or "".
func foreignPage(r *http.Request, allowed map[string]bool, onlyThisMachine bool) string {
	host := strings.TrimSpace(r.Host)
	scheme := "http://"
	if r.TLS != nil {
		scheme = "https://"
	}
	own := scheme + normalizedOrigin(host)
	for _, value := range r.Header.Values("Origin") {
		if origin := normalizedOrigin(value); origin != own && !allowed[origin] {
			return "origin not allowed"
		}
	}
	if onlyThisMachine && !isThisMachine(host) {
		return "host not allowed"
	}
	return ""
}
