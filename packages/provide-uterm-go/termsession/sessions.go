//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package termsession

import (
	"cmp"
	"context"
	"net/http"
	"time"

	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/defaults"
	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/emulator"
	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/transports"
	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/wsalive"
)

// TelnetOptions configure ConnectTelnet.
type TelnetOptions struct {
	// Cols/Rows default to 80×25 (also sent via NAWS).
	Cols, Rows int
	// Term is the TTYPE terminal string; "" selects "ANSI".
	Term string
	// ConnectTimeout defaults to 30s.
	ConnectTimeout time.Duration
	// ReceiveEncoding is what the output is read as (see Options.ReceiveEncoding).
	ReceiveEncoding emulator.Encoding
	// ControlFrames enables inline DLE/STX control-frame parsing (see
	// Options.ControlFrames). Off by default.
	ControlFrames bool
}

// NewTelnetSession builds a telnet-backed TransportSession (full RFC 854 IAC
// negotiation with NAWS/TTYPE — required by TWGS and other BBS servers).
// CP437 send encoding preserves the high-byte/ANSI conventions BBS servers
// expect. Call Connect to dial. Port of telnet_session.TelnetSession.
func NewTelnetSession(host string, port int, opts TelnetOptions) *TransportSession {
	transport := transports.NewTelnetTransport()
	connect := func(ctx context.Context) error {
		return transport.Connect(ctx, host, port, opts.connection())
	}
	return New(transport, connect, Options{
		Cols: opts.Cols, Rows: opts.Rows, SendEncoding: EncodingCP437, ReceiveEncoding: opts.ReceiveEncoding,
		ControlFrames: opts.ControlFrames,
	})
}

// connection is what the transport is told, the defaults filled in.
func (o TelnetOptions) connection() transports.ConnectOptions {
	return transports.ConnectOptions{
		Cols: orElse(o.Cols, 80), Rows: orElse(o.Rows, 25), Term: cmp.Or(o.Term, "ANSI"),
		Timeout: cmp.Or(o.ConnectTimeout, 30*time.Second),
	}
}

// orElse is size, or usual if it is none.
func orElse(size, usual int) int {
	if size <= 0 {
		return usual
	}
	return size
}

// ConnectTelnet dials a telnet server and returns a connected session. Port
// of telnet_session.connect_telnet.
func ConnectTelnet(ctx context.Context, host string, port int, opts TelnetOptions) (*TransportSession, error) {
	s := NewTelnetSession(host, port, opts)
	if err := s.Connect(ctx); err != nil {
		return nil, err
	}
	return s, nil
}

// WSOptions configure ConnectWS.
type WSOptions struct {
	// Cols/Rows default to 80×25.
	Cols, Rows int
	// Origin, when non-empty, is sent on the upgrade so workers that gate
	// cross-origin WS upgrades (the 4403 path) see an allowed Origin.
	Origin string
	// AdditionalHeaders are extra upgrade headers.
	AdditionalHeaders http.Header
	// OpenTimeout is how long opening the connection may take; 0 is 10 seconds.
	OpenTimeout time.Duration
	// PingInterval is how long the peer says nothing before it is asked whether it is
	// there, and PingTimeout how long it has for its answer; 0 is 20 seconds.
	PingInterval, PingTimeout time.Duration
	// CloseTimeout is how long the peer has to answer the close (see
	// transports.WSOptions).
	CloseTimeout time.Duration
	// ReceiveEncoding is what the output is read as (see Options.ReceiveEncoding).
	ReceiveEncoding emulator.Encoding
	// TextFrames, BinaryAsUTF8 and Received are as in transports.WSOptions. The output
	// that comes of them is read as ReceiveEncoding.
	TextFrames   transports.TextEncoding
	BinaryAsUTF8 bool
	Received     func(bytes int)
	// ControlFrames enables inline DLE/STX control-frame parsing (see
	// Options.ControlFrames). Off by default.
	ControlFrames bool
}

// NewWSSession builds a WebSocket-backed TransportSession (UTF-8 send
// encoding). Call Connect to dial. Port of ws_session.WebSocketSession.
func NewWSSession(url string, opts WSOptions) *TransportSession {
	transport := transports.NewWebSocketTransport()
	connect := func(ctx context.Context) error {
		return transport.Connect(ctx, "", 0, opts.connection(url))
	}
	return New(transport, connect, Options{
		Cols: opts.Cols, Rows: opts.Rows, SendEncoding: EncodingUTF8, ReceiveEncoding: opts.ReceiveEncoding,
		ControlFrames: opts.ControlFrames,
	})
}

// connection is what the transport is told, the defaults filled in.
func (o WSOptions) connection(url string) transports.ConnectOptions {
	usual := wsalive.Usual()
	return transports.ConnectOptions{
		Cols: orElse(o.Cols, 80), Rows: orElse(o.Rows, 25), Timeout: o.OpenTimeout,
		WS: transports.WSOptions{
			URL: url, Origin: o.Origin, Headers: o.AdditionalHeaders,
			Asking:       wsalive.Asking{Every: cmp.Or(o.PingInterval, usual.Every), Within: cmp.Or(o.PingTimeout, usual.Within)},
			CloseTimeout: cmp.Or(o.CloseTimeout, defaults.WSCloseTimeout*time.Second),
			TextFrames:   cmp.Or(o.TextFrames, transports.TextLatin1), BinaryAsUTF8: o.BinaryAsUTF8, Received: o.Received,
		},
	}
}

// ConnectWS dials a WebSocket server and returns a connected session. Port
// of ws_session.connect_ws.
func ConnectWS(ctx context.Context, url string, opts WSOptions) (*TransportSession, error) {
	s := NewWSSession(url, opts)
	if err := s.Connect(ctx); err != nil {
		return nil, err
	}
	return s, nil
}
