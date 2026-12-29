//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package server

import (
	"fmt"
	"math"
	"net/http"
	"unicode/utf8"

	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/serverconfig"
)

// queryIntFault is what the reference's framework says of a query parameter that
// is not a whole number between least and most, nil if it is one.
func queryIntFault(text string, number int, whole bool, least, most int) map[string]any {
	fault := func(kind, msg string) map[string]any {
		return map[string]any{"type": kind, "msg": msg, "input": text}
	}
	switch {
	case !whole:
		return fault("int_parsing", "Input should be a valid integer, unable to parse string as an integer")
	case number < least:
		out := fault("greater_than_equal", fmt.Sprintf("Input should be greater than or equal to %d", least))
		out["ctx"] = map[string]any{"ge": least}
		return out
	case number > most:
		out := fault("less_than_equal", fmt.Sprintf("Input should be less than or equal to %d", most))
		out["ctx"] = map[string]any{"le": most}
		return out
	}
	return nil
}

// readQueryInt reads a query parameter as the reference does.
func readQueryInt(text string, least, most int) (int, map[string]any) {
	number, _, whole := serverconfig.ReadInt(text)
	// A number too large for an int is one all the same, and out of bounds.
	whole = whole || number == math.MaxInt || number == math.MinInt
	return number, queryIntFault(text, number, whole, least, most)
}

// asked reads what the path and the query of a request name, and gathers what is wrong with
// it: the reference's framework says all of that at once, and before the route looks at
// anything else.
type asked struct {
	r      *http.Request
	faults []map[string]any
}

// fault adds what is wrong with what place has as name.
func (a *asked) fault(place, name string, fault map[string]any) {
	fault["loc"] = []string{place, name}
	a.faults = append(a.faults, fault)
}

// mismatch adds that value, which place has as name, is not what allowed takes.
func (a *asked) mismatch(place, name, value, allowed string) {
	a.fault(place, name, map[string]any{
		"type":  "string_pattern_mismatch",
		"msg":   "String should match pattern '" + allowed + "'",
		"input": value,
		"ctx":   map[string]any{"pattern": allowed},
	})
}

// id is the id that the path has as name.
func (a *asked) id(name string) string {
	value := a.r.PathValue(name)
	if !validID(value) {
		a.mismatch("path", name, value, idRule)
	}
	return value
}

// lease is the id of a lease that the path has.
func (a *asked) lease() string {
	value := a.r.PathValue("hijack_id")
	if !hijackIDPattern.MatchString(value) {
		a.mismatch("path", "hijack_id", value, hijackIDPattern.String())
	}
	return value
}

// number is the whole number that the query has as name, or preset without one.
func (a *asked) number(name string, preset, least, most int) int {
	given := a.r.URL.Query()[name]
	if len(given) == 0 {
		return preset
	}
	number, fault := readQueryInt(given[len(given)-1], least, most)
	if fault != nil {
		a.fault("query", name, fault)
	}
	return number
}

// text is what the query has as name, of at most that many characters, and "" without it.
func (a *asked) text(name string, most int) string {
	given := a.r.URL.Query()[name]
	if len(given) == 0 {
		return ""
	}
	text := given[len(given)-1]
	if fault := queryTextFault(text, most); fault != nil {
		a.fault("query", name, fault)
	}
	return text
}

// refused answers with what is wrong, and reports whether anything is.
func (a *asked) refused(w http.ResponseWriter) bool {
	if len(a.faults) == 0 {
		return false
	}
	writeJSON(w, http.StatusUnprocessableEntity, map[string]any{"detail": a.faults})
	return true
}

// queryTextFault is what the reference's framework says of a text of more than most
// characters, nil if it is none.
func queryTextFault(text string, most int) map[string]any {
	if utf8.RuneCountInString(text) <= most {
		return nil
	}
	return map[string]any{
		"type": "string_too_long", "msg": fmt.Sprintf("String should have at most %d characters", most),
		"input": text, "ctx": map[string]any{"max_length": most},
	}
}
