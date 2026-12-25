//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package server

import (
	"bytes"
	"encoding/json"
	"errors"
	"io"
	"math"
	"net/http"
	"regexp"
	"strconv"
	"strings"

	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/hub"
)

// writeJSON serializes v as JSON with the given status code. It matches the
// FastAPI default: Content-Type application/json, no HTML escaping of the body
// beyond Go's standard encoder (which is byte-compatible for the shapes here).
func writeJSON(w http.ResponseWriter, status int, v any) {
	w.Header().Set("Content-Type", "application/json")
	w.WriteHeader(status)
	enc := json.NewEncoder(w)
	enc.SetEscapeHTML(false)
	// A write/encode failure at this point means the client hung up; there is
	// nothing more the handler can do, so the error is intentionally dropped.
	_ = enc.Encode(v)
}

// detailError writes the FastAPI hand-raised error envelope {"detail": msg}
// with the given status. This is the shape every HTTPException(detail=str)
// serializes to in the Python server.
func detailError(w http.ResponseWriter, status int, msg string) {
	writeJSON(w, status, map[string]any{"detail": msg})
}

// routeFallback wraps the ServeMux so the two refusals the mux answers on its
// own — a path in no route table, and a known path with an unregistered method
// — leave through detailError like every hand-raised refusal, instead of
// net/http's plain-text defaults ("404 page not found\n" / "Method Not
// Allowed\n"). The reference (FastAPI) server answers {"detail": "Not Found"}
// and {"detail": "Method Not Allowed"}; pinned by conformance/live scenario
// 003_error_shapes.
//
// The 404-vs-405 decision (and the Allow header a 405 must carry) stays with
// net/http: when Handler reports no matching pattern it hands back the very
// handler it would have run, so we run that handler against a header-only
// recorder and re-emit its verdict in the JSON envelope. That keeps one
// implementation of the routing rules rather than a second, drifting copy.
//
// A matched request is dispatched through mux.ServeHTTP, not through the
// handler Handler returned: only ServeHTTP populates the {wildcard} path values
// that r.PathValue reads.
func routeFallback(mux *http.ServeMux) http.Handler {
	return http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		h, pattern := mux.Handler(r)
		if pattern != "" {
			mux.ServeHTTP(w, r)
			return
		}
		rec := &headerOnlyRecorder{header: http.Header{}, status: http.StatusNotFound}
		h.ServeHTTP(rec, r)
		if allow := rec.header.Get("Allow"); allow != "" {
			w.Header().Set("Allow", allow)
		}
		detailError(w, rec.status, http.StatusText(rec.status))
	})
}

// headerOnlyRecorder is an http.ResponseWriter that captures the status and
// headers of net/http's default not-found / method-not-allowed handlers and
// discards their plain-text body.
type headerOnlyRecorder struct {
	header http.Header
	status int
	wrote  bool
}

func (rec *headerOnlyRecorder) Header() http.Header { return rec.header }

func (rec *headerOnlyRecorder) WriteHeader(code int) {
	if !rec.wrote {
		rec.status = code
		rec.wrote = true
	}
}

func (rec *headerOnlyRecorder) Write(b []byte) (int, error) { return len(b), nil }

// bridgeError writes the bridge-route error envelope {"error": msg}. The
// bridge REST hijack routes use this shape (JSONResponse({"error": ...})),
// distinct from the {"detail": ...} shape of the /api routes.
func bridgeError(w http.ResponseWriter, status int, msg string) {
	writeJSON(w, status, map[string]any{"error": msg})
}

// jsonObjectBody decodes a body that must be a JSON object, or answers 422 and
// returns ok=false. Unlike decodeJSONBody it takes neither an empty body nor
// null for an object. Port of fanout/_routes._json_object.
func jsonObjectBody(w http.ResponseWriter, r *http.Request) (map[string]any, bool) {
	raw, err := io.ReadAll(r.Body)
	r.Body = io.NopCloser(bytes.NewReader(raw))
	body, ok := decodeJSONBody(r)
	if err != nil || !ok || !bytes.HasPrefix(bytes.TrimSpace(raw), []byte("{")) {
		detailError(w, http.StatusUnprocessableEntity, "request body must be a JSON object")
		return nil, false
	}
	return body, true
}

// requiredJSONBody is decodeJSONBody for a handler that would otherwise act on
// the defaults of a body it could not read: that is a 422 and ok=false.
func requiredJSONBody(w http.ResponseWriter, r *http.Request) (map[string]any, bool) {
	body, ok := decodeJSONBody(r)
	if !ok {
		detailError(w, http.StatusUnprocessableEntity, "invalid request body")
	}
	return body, ok
}

// watchPattern reads the pattern query parameter of an event watch (nil when
// absent). One an event watch cannot use is a 422 and ok=false. Port of
// routes/_helpers.watch_pattern.
func watchPattern(w http.ResponseWriter, r *http.Request) (pattern *string, ok bool) {
	text := r.URL.Query().Get("pattern")
	if text == "" {
		return nil, true
	}
	if err := hub.ValidateWatchPattern(text); err != nil {
		detailError(w, http.StatusUnprocessableEntity, "pattern is not a valid regex")
		return nil, false
	}
	return &text, true
}

// decodeJSONBody decodes the request body into a map. A missing/empty body
// yields an empty map (ok=true) so optional-body routes behave like FastAPI's
// `request: Model | None = None`. A malformed body yields ok=false.
func decodeJSONBody(r *http.Request) (map[string]any, bool) {
	if r.Body == nil {
		return map[string]any{}, true
	}
	raw, err := io.ReadAll(r.Body)
	if err != nil {
		return nil, false
	}
	dec := json.NewDecoder(bytes.NewReader(spellNonFinite(raw)))
	dec.UseNumber()
	var m map[string]any
	if err := dec.Decode(&m); err != nil {
		// EOF (empty body) is treated as an empty object, matching the
		// optional-body Pydantic default; any other error is a real parse
		// failure.
		if err.Error() == "EOF" {
			return map[string]any{}, true
		}
		return nil, false
	}
	if m == nil {
		m = map[string]any{}
	}
	return plainNumbers(m).(map[string]any), true
}

// nonFinite finds the numbers Python's json reads and JSON does not have. A
// string is matched whole, so that what is in one is left alone.
var nonFinite = regexp.MustCompile(`"(?:[^"\\]|\\.)*"|NaN|-?Infinity`)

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

// millisecondsField reads an optional duration body field as wholeNumber does,
// and refuses one that no clock can wait for. Port of fanout/_routes._milliseconds.
func millisecondsField(body map[string]any, key string) (*int, error) {
	const past64Bits = 1 << 63
	if number, err := anyWholeNumber(body, key); err == nil && number != nil && math.Abs(*number) >= past64Bits {
		return nil, errors.New(key + " must be a whole number")
	}
	return wholeNumber(body, key)
}

// textField reads a text body field, empty when absent; the error is the 422
// detail for anything else in it, null included. Port of fanout/_routes._text.
func textField(body map[string]any, key string) (string, error) {
	text, isText := body[key].(string)
	if _, given := body[key]; given && !isText {
		return "", errors.New(key + " must be a string")
	}
	return text, nil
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
