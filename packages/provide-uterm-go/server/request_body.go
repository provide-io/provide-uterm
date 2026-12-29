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
	"mime"
	"net/http"
	"regexp"
	"strings"
	"unicode/utf8"

	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/boundedjson"
)

// A body that cannot be read is not an empty one: a route that takes the one for the
// other does something that nobody asked for. The corpus `requestbodies` has the answer
// of each route.

// What a body is refused with.
const (
	bodyNotRead   = "There was an error parsing the body"
	bodyInvalid   = "invalid request body"
	bodyNotObject = "request body must be a JSON object"
)

var (
	errBodyInvalid = errors.New(bodyInvalid)
	errBodyNotUTF8 = errors.New("the body is not UTF-8")
)

// requiredBody reads the JSON object a request has to bring, sent as JSON, or refuses the
// request and returns ok=false.
func requiredBody(w http.ResponseWriter, r *http.Request) (body map[string]any, ok bool) {
	body, err := typedObject(r)
	if err == nil && body == nil {
		err = errBodyInvalid
	}
	return body, refuseBody(w, err)
}

// optionalBody is requiredBody for a request that may as well bring none, or null.
func optionalBody(w http.ResponseWriter, r *http.Request) (body map[string]any, ok bool) {
	body, err := typedObject(r)
	return body, refuseBody(w, err)
}

// refuseBody answers a request whose body was not read because of err, if there is one,
// and reports whether it goes on.
func refuseBody(w http.ResponseWriter, err error) bool {
	if err == nil {
		return true
	}
	if errors.Is(err, errBodyNotUTF8) {
		detailError(w, http.StatusBadRequest, bodyNotRead)
	} else {
		detailError(w, http.StatusUnprocessableEntity, bodyInvalid)
	}
	return false
}

// typedObject reads the JSON object of a request; nil if there is no body, or null. What
// is not sent as JSON is not read as it.
func typedObject(r *http.Request) (map[string]any, error) {
	body, err := writtenObject(r)
	plainNumbers(body)
	return body, err
}

// writtenObject is typedObject with each number as it was written, a json.Number.
func writtenObject(r *http.Request) (map[string]any, error) {
	raw, err := io.ReadAll(r.Body)
	switch {
	case err != nil:
		return nil, errBodyInvalid
	case len(raw) == 0:
		return nil, nil
	case !isJSONType(r.Header.Get("Content-Type")):
		return nil, errBodyInvalid
	}
	return objectOrNull(raw)
}

// isJSONType reports whether a Content-Type stands for JSON.
func isJSONType(contentType string) bool {
	name, _, err := mime.ParseMediaType(contentType)
	subtype, isApplication := strings.CutPrefix(name, "application/")
	return err == nil && isApplication && (subtype == "json" || strings.HasSuffix(subtype, "+json"))
}

// objectBody is requiredBody for a route with words of its own for a request that
// brings no JSON object, which refuse writes. Port of server/json_bodies.json_object.
func objectBody(w http.ResponseWriter, r *http.Request, refuse func()) (body map[string]any, ok bool) {
	body, err := typedObject(r)
	return refuseNoObject(w, body, err, refuse)
}

// refuseNoObject is what objectBody makes of what was read.
func refuseNoObject(w http.ResponseWriter, body map[string]any, err error, refuse func()) (map[string]any, bool) {
	switch {
	case errors.Is(err, errBodyNotUTF8):
		return nil, refuseBody(w, err)
	case err != nil || body == nil:
		refuse()
		return nil, false
	}
	return body, true
}

// jsonObjectBody is objectBody in the words that most of its routes have.
func jsonObjectBody(w http.ResponseWriter, r *http.Request) (map[string]any, bool) {
	return objectBody(w, r, func() { detailError(w, http.StatusUnprocessableEntity, bodyNotObject) })
}

// objectOrNull reads raw, which has to be one JSON object, or null, which is nil.
func objectOrNull(raw []byte) (map[string]any, error) {
	if !utf8.Valid(raw) {
		return nil, errBodyNotUTF8
	}
	if !boundedjson.Within(raw, boundedjson.MaxDepth) {
		return nil, errBodyInvalid
	}
	dec := json.NewDecoder(bytes.NewReader(spellNonFinite(raw)))
	dec.UseNumber()
	var body map[string]any
	if dec.Decode(&body) != nil {
		return nil, errBodyInvalid
	}
	if _, err := dec.Token(); !errors.Is(err, io.EOF) {
		return nil, errBodyInvalid
	}
	return body, nil
}

// nonFinite finds the numbers Python's json reads and JSON does not have. A
// string is matched whole, so that what is in one is left alone.
var nonFinite = regexp.MustCompile(`"(?:[^"\\]|\\.)*"|NaN|-?Infinity`)
