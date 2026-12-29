//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package server

import (
	"bytes"
	"encoding/json"
	"errors"
	"math"
	"net/http"
	"regexp"
	"strconv"
	"strings"

	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/hub"
	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/webserver"
)

// writeJSON is [webserver.WriteJSON], under the name that every route here uses.
func writeJSON(w http.ResponseWriter, status int, v any) { webserver.WriteJSON(w, status, v) }

// detailError writes the FastAPI hand-raised error envelope {"detail": msg}
// with the given status. This is the shape every HTTPException(detail=str)
// serializes to in the Python server.
func detailError(w http.ResponseWriter, status int, msg string) {
	writeJSON(w, status, map[string]any{"detail": msg})
}

// bridgeError writes the bridge-route error envelope {"error": msg}. The
// bridge REST hijack routes use this shape (JSONResponse({"error": ...})),
// distinct from the {"detail": ...} shape of the /api routes.
func bridgeError(w http.ResponseWriter, status int, msg string) {
	writeJSON(w, status, map[string]any{"error": msg})
}

// watchPattern is the pattern of an event watch, nil for none. One an event watch cannot
// use is a 422 and ok=false. Port of routes/_helpers.watch_pattern.
func watchPattern(w http.ResponseWriter, text string) (pattern *string, ok bool) {
	if text == "" {
		return nil, true
	}
	if err := hub.ValidateWatchPattern(text); err != nil {
		detailError(w, http.StatusUnprocessableEntity, "invalid pattern: "+err.Error())
		return nil, false
	}
	return &text, true
}

// spellNonFinite writes each NaN and Infinity in a body as a number past the
// largest double, so that the body is read and the field that holds one is
// refused by name, rather than the body as a whole.
func spellNonFinite(raw []byte) []byte {
	if !bytes.Contains(raw, []byte("NaN")) && !bytes.Contains(raw, []byte("Infinity")) {
		return raw
	}
	return nonFinite.ReplaceAllFunc(raw, func(token []byte) []byte {
		if token[0] == '"' {
			return token
		}
		return []byte("1e999")
	})
}

// StringList reads a value that must be a list of strings, decoded from JSON or
// built here, each kept as it was written; ok=false when it is anything else.
func StringList(value any) (list []string, ok bool) {
	if list, ok = value.([]string); ok {
		return list, true
	}
	items, ok := value.([]any)
	if !ok {
		return nil, false
	}
	list = make([]string, len(items))
	for i, item := range items {
		if list[i], ok = item.(string); !ok {
			return nil, false
		}
	}
	return list, true
}

// plainNumbers replaces each number in a decoded body, in place, with its
// float64. One past the largest double stays the json.Number it was written as,
// which no field reads as a number.
func plainNumbers(value any) any {
	switch v := value.(type) {
	case json.Number:
		if f, err := v.Float64(); err == nil {
			return f
		}
	case map[string]any:
		for key, item := range v {
			v[key] = plainNumbers(item)
		}
	case []any:
		for i, item := range v {
			v[i] = plainNumbers(item)
		}
	}
	return value
}

// maxWholeNumber bounds what wholeNumber returns, so that the callers' own
// arithmetic on it cannot overflow. Nothing they read is anywhere near it.
const maxWholeNumber = 1 << 53

var wholeNumberText = regexp.MustCompile(`^[+-]?[0-9]+(_[0-9]+)*$`)

// wholeNumber reads an optional integer body field: absent and null both mean
// it was not given, a fraction is truncated, and digits given as text count. The
// error is the 422 detail for anything else. Port of routes/_helpers.whole_number.
func wholeNumber(body map[string]any, key string) (*int, error) {
	number, err := anyWholeNumber(body, key)
	if number == nil || err != nil {
		return nil, err
	}
	whole := int(max(-maxWholeNumber, min(maxWholeNumber, *number)))
	return &whole, nil
}

// anyWholeNumber is the number that wholeNumber reads, before it is bounded.
func anyWholeNumber(body map[string]any, key string) (*float64, error) {
	var number float64
	switch v := body[key].(type) {
	case nil:
		return nil, nil
	case float64:
		number = v
	case string:
		text := strings.TrimSpace(v)
		if !wholeNumberText.MatchString(text) {
			return nil, errors.New(key + " must be a whole number")
		}
		// Digits alone always parse; past the largest double they are ±Inf.
		number, _ = strconv.ParseFloat(strings.ReplaceAll(text, "_", ""), 64)
	default:
		return nil, errors.New(key + " must be a whole number")
	}
	return &number, nil
}

// finiteNumber reads an optional number body field, which may be spelled as text.
// The error is the 422 detail for one that is not finite: every comparison with a
// NaN is false, so a filter built on one lets everything through. Port of
// routes/_helpers.finite_number.
func finiteNumber(body map[string]any, key string) (*float64, error) {
	raw := body[key]
	if raw == nil {
		return nil, nil
	}
	value, isNumber := raw.(float64)
	if text, isText := raw.(string); isText {
		parsed, err := strconv.ParseFloat(strings.TrimSpace(text), 64)
		value, isNumber = parsed, err == nil
	}
	if !isNumber || math.IsNaN(value) || math.IsInf(value, 0) {
		return nil, errors.New(key + " must be a finite number")
	}
	return &value, nil
}
