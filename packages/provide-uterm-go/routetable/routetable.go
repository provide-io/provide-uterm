//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

// Package routetable is an http.ServeMux that says what it serves, so that a test
// can ask a server for everything it has.
package routetable

import (
	"net/http"
	"regexp"
	"slices"
	"strings"
)

// Table is an [http.ServeMux] that remembers its patterns.
type Table struct {
	*http.ServeMux
	patterns []string
}

// New returns an empty table.
func New() *Table { return &Table{ServeMux: http.NewServeMux()} }

// Handle registers handler, like [http.ServeMux.Handle].
func (t *Table) Handle(pattern string, handler http.Handler) {
	t.ServeMux.Handle(pattern, handler)
	t.patterns = append(t.patterns, pattern)
}

// HandleFunc registers handler, like [http.ServeMux.HandleFunc].
func (t *Table) HandleFunc(pattern string, handler func(http.ResponseWriter, *http.Request)) {
	t.Handle(pattern, http.HandlerFunc(handler))
}

// Registered reports whether pattern is a literal registered by the application.
func (t *Table) Registered(pattern string) bool { return slices.Contains(t.patterns, pattern) }

// Example is a request that a pattern matches.
type Example struct{ Pattern, Method, Path string }

var wildcard = regexp.MustCompile(`\{[^}]*\}`)

// Examples returns a request for every pattern, with name for every wildcard. A
// pattern of any method has one for each that a server gives a meaning to.
func (t *Table) Examples(name string) []Example {
	var examples []Example
	for _, pattern := range t.patterns {
		methods := []string{http.MethodGet, http.MethodPost, http.MethodPut, http.MethodPatch, http.MethodDelete}
		path := pattern
		if method, rest, found := strings.Cut(pattern, " "); found {
			methods, path = []string{method}, rest
		}
		path = wildcard.ReplaceAllString(strings.TrimSuffix(path, "{$}"), name)
		for _, method := range methods {
			examples = append(examples, Example{pattern, method, path})
		}
	}
	return examples
}
