//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

// Package bodylimit holds the bodies of requests to a length. Port of
// server/body_limit.py.
package bodylimit

import (
	"bytes"
	"io"
	"net/http"
	"strconv"
	"time"
)

// MaxBodyBytes is how long the body of a request may be.
const MaxBodyBytes = 2 * 1024 * 1024

// linger is how long whoever sends a longer one may go on. A connection that is closed
// with something unread in it may take the answer with it.
const linger = time.Second

const refusal = `{"detail":"request body too large"}`

// Wrap hands a request on to next once all of its body is here, if that is no longer
// than [MaxBodyBytes].
//
// It is not a check in the routes, which read their bodies in several ways. The body is
// waited for and not only counted on its way: a route that has it cut off may take what
// it got for the whole, or for none.
func Wrap(next http.Handler) http.Handler {
	return http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		if r.ContentLength > MaxBodyBytes {
			refuse(w, r)
			return
		}
		if r.Body == nil || r.Body == http.NoBody {
			next.ServeHTTP(w, r)
			return
		}
		body, err := io.ReadAll(io.LimitReader(r.Body, MaxBodyBytes+1))
		if err != nil {
			w.WriteHeader(http.StatusBadRequest) // nobody is there to read it, or it was no request
			return
		}
		if len(body) > MaxBodyBytes {
			refuse(w, r)
			return
		}
		r.Body = io.NopCloser(bytes.NewReader(body))
		next.ServeHTTP(w, r)
	})
}

func refuse(w http.ResponseWriter, r *http.Request) {
	connection := http.NewResponseController(w)
	_ = connection.EnableFullDuplex() // or the answer waits for more of the body
	header := w.Header()
	header.Set("Content-Type", "application/json")
	header.Set("Content-Length", strconv.Itoa(len(refusal)))
	header.Set("Connection", "close")
	w.WriteHeader(http.StatusRequestEntityTooLarge)
	_, _ = io.WriteString(w, refusal)
	_ = connection.Flush()
	_ = connection.SetReadDeadline(time.Now().Add(linger))
	_, _ = io.Copy(io.Discard, r.Body)
}
