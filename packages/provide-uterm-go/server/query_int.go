//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package server

import (
	"fmt"
	"math"
	"net/http"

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

// boundedQueryInt is the whole number that r has as name, or preset without
// one. For anything else it writes the refusal and returns ok=false.
func boundedQueryInt(w http.ResponseWriter, r *http.Request, name string, preset, least, most int) (int, bool) {
	given := r.URL.Query()[name]
	if len(given) == 0 {
		return preset, true
	}
	number, fault := readQueryInt(given[len(given)-1], least, most)
	if fault != nil {
		fault["loc"] = []string{"query", name}
		writeJSON(w, http.StatusUnprocessableEntity, map[string]any{"detail": []any{fault}})
		return 0, false
	}
	return number, true
}
