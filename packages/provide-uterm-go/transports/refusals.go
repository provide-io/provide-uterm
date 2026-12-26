//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package transports

import (
	"context"
	"net/http"
)

// SettingsError is that no connection can be made with the settings given, however often
// it is tried.
type SettingsError struct{ Err error }

func (e *SettingsError) Error() string { return e.Err.Error() }

// Unwrap returns the cause.
func (e *SettingsError) Unwrap() error { return e.Err }

// HandshakeError is a WebSocket handshake that was answered, and not with a socket.
type HandshakeError struct {
	// Status is the answer's HTTP status.
	Status int
	Err    error
}

func (e *HandshakeError) Error() string { return e.Err.Error() }

// Unwrap returns the cause.
func (e *HandshakeError) Unwrap() error { return e.Err }

// Refused reports whether the other side will not have us, rather than being unable to.
func (e *HandshakeError) Refused() bool {
	return e.Status == http.StatusUnauthorized || e.Status == http.StatusForbidden || e.Status == http.StatusNotFound
}

// closeWhenDone closes conn once ctx is over, for a protocol that knows of no context.
// The returned function ends that, and says why it was closed if it was.
func closeWhenDone(ctx context.Context, conn interface{ Close() error }) (release func() error) {
	stop := context.AfterFunc(ctx, func() { _ = conn.Close() })
	return func() error {
		if stop() {
			return nil
		}
		return context.Cause(ctx)
	}
}
