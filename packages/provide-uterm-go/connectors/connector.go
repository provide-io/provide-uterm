//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

// Package connectors is the Go port of the provide-uterm server session
// connector layer (packages/provide-uterm-server/.../connectors). It provides a
// Connector interface mirroring the Python SessionConnector ABC (base.py) plus
// the built-in implementations. ssh, telnet, websocket and pty each drive a live
// termsession.TransportSession (and thus a session.Session) over the matching
// transports.ConnectionTransport, pty_capture shows the terminal of somebody who
// logged in, shell is a demonstration in memory, and ushell runs a few commands of its
// own. Only pty starts a program.
//
// Deviation from Python: the transport connectors run a background reader goroutine
// (inside TransportSession) rather than the Python poll_messages pull loop.
package connectors

import (
	"context"

	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/session"
	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/termsession"
)

// Connector is the abstraction the hosted session runtime drives. It is the Go
// port of provide.uterm.server.connectors.base.SessionConnector. Every method
// maps to a Python coroutine of the same intent:
//
//	Start        -> start
//	Stop         -> stop
//	IsConnected  -> is_connected
//	HandleInput  -> handle_input
//	HandleControl-> handle_control
//	SetMode      -> set_mode
//	Clear        -> clear
//	Snapshot     -> get_snapshot
//	Analysis     -> get_analysis
//	Events       -> poll_messages (buffered, not pulled)
//
// Session exposes the live TransportSession (nil until Start succeeds) so the
// server registry can read snapshots and route I/O through one object.
type Connector interface {
	// Start opens the upstream session (dials the transport, starts the reader).
	Start(ctx context.Context) error
	// Stop tears the upstream session down. Safe to call when never started.
	Stop(ctx context.Context) error
	// IsConnected reports whether the connector currently has a live link.
	IsConnected() bool
	// HandleInput forwards user input to the upstream session.
	HandleInput(ctx context.Context, data string) error
	// HandleControl applies a control action ("pause"/"resume"/"step").
	HandleControl(action string) error
	// SetMode switches the input mode ("open"/"hijack"). Invalid → error.
	SetMode(mode string) error
	// Clear resets the emulated screen.
	Clear() error
	// Snapshot returns the current emulated screen state (zero value if not started).
	Snapshot() session.Snapshot
	// Analysis returns a human-readable multi-line analysis string.
	Analysis() string
	// Session exposes the live TransportSession, or nil when not connected, or when
	// the connector has no such thing (see [Speaker]).
	Session() *termsession.TransportSession
}

// Speaker is a connector without a terminal that something writes to: it says itself
// what the hub is to be sent.
type Speaker interface {
	Connector
	// Listen has say called with the frames that answer what was typed, or what a
	// hijack, a new input mode or Clear did, in their order. say must not wait, nor call the
	// connector.
	Listen(say func(frames []map[string]any))
	// Frame is the snapshot frame of the screen as it is.
	Frame() map[string]any
	// InStep calls do while the screen shows all that was said and nothing else. do must
	// not call the connector, except for Frame.
	InStep(do func())
}
