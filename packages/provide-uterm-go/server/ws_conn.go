//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package server

import (
	"context"
	"errors"
	"sync"
	"time"

	"github.com/coder/websocket"

	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/deckmux"
	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/hub"
	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/serverauth"
	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/withdrawal"
	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/wsalive"
)

// wsBase serializes writes to a coder/websocket connection, which requires that
// only one goroutine writes at a time. The hub pushes frames from its router
// goroutines while the handler's send paths also write, so every write goes
// through writeMu.
type wsBase struct {
	conn      *websocket.Conn
	writeOnce sync.Once
	writeGate chan struct{}
	// visit is what ends it from outside; nil for whatever is not at a door.
	visit *withdrawal.Visit
	// closeGrace overrides browserCloseGrace for this connection when it is
	// non-zero. It is a field rather than a package variable a test assigns,
	// because a handler left running by an earlier test reads the grace too, and
	// a shared variable written under it is a data race.
	closeGrace time.Duration
}

// hasEnded reports whether the right to it has.
func (b *wsBase) hasEnded() bool { return b.visit != nil && b.visit.End() != nil }

// read is the next message, or an error at once when the right to the socket ends:
// whoever is at the other end says no more then.
func (b *wsBase) read(ctx context.Context) (websocket.MessageType, []byte, error) {
	type message struct {
		kind websocket.MessageType
		data []byte
		err  error
	}
	came := make(chan message, 1)
	go func() {
		kind, data, err := wsalive.Read(ctx, b.conn)
		came <- message{kind, data, err}
	}()
	var ended <-chan struct{}
	if b.visit != nil {
		ended = b.visit.Ended()
	}
	select {
	case one := <-came:
		if !b.hasEnded() {
			return one.kind, one.data, one.err
		}
	case <-ended:
	}
	return 0, nil, errRightEnded
}

// tellWhy closes a socket whose right has ended, once it was put away.
func (b *wsBase) tellWhy() {
	if b.hasEnded() {
		end := b.visit.End()
		_ = b.closeSocket(end.Code, end.Reason)
	}
}

func (b *wsBase) withWrite(ctx context.Context, fn func() error) error {
	b.writeOnce.Do(func() {
		b.writeGate = make(chan struct{}, 1)
		b.writeGate <- struct{}{}
	})
	select {
	case <-ctx.Done():
		return ctx.Err()
	case <-b.writeGate:
	}
	defer func() { b.writeGate <- struct{}{} }()
	if b.hasEnded() {
		return errRightEnded
	}
	return fn()
}

// SendText writes an already-control-framed payload as a WS text message. This
// satisfies hub.BrowserSender and hub.WorkerWS.
func (b *wsBase) SendText(ctx context.Context, payload string) error {
	return b.withWrite(ctx, func() error {
		return b.conn.Write(ctx, websocket.MessageText, []byte(payload))
	})
}

// workerConn adapts a worker WebSocket to hub.WorkerWS + hub.WorkerCloser.
type workerConn struct{ wsBase }

// Close closes the worker socket (hub.WorkerCloser).
func (c *workerConn) Close(_ context.Context, code int, reason string) error {
	return c.conn.Close(websocket.StatusCode(code), reason)
}

// browserConn adapts a browser WebSocket to hub.BrowserSender + hub.BrowserCloser.
// It also carries the resolved principal so the hub's identity provider (when
// wired) can read it via UtermPrincipal. The embedded deckmux.AnonConn gives it
// a stable per-connection anonymous DeckMux identity (satisfying deckmux.Conn),
// so an anonymous browser's presence/ownership never leaks across reconnects.
type browserConn struct {
	wsBase
	deckmux.AnonConn
	principal *serverauth.Principal
	// onlyWatches is whether it is there to watch a public session of a tenant that its
	// person is not of. Set when its role is resolved.
	onlyWatches bool
	sourceIP    string // where it was opened from, for the audit log
	// outbox takes what is sent to it. One without is only who somebody is.
	outbox *browserOutbox
}

// browserCloseGrace is how long a caller waits on a close before moving on.
const browserCloseGrace = 2 * time.Second

// grace is how long Close waits on this connection's peer.
func (b *wsBase) grace() time.Duration {
	if b.closeGrace > 0 {
		return b.closeGrace
	}
	return browserCloseGrace
}

// errBrowserCloseTimedOut is what Close returns when the peer has not answered
// the close handshake within the grace. The close is still under way.
var errBrowserCloseTimedOut = errors.New("browser close handshake unanswered after the grace; closing in the background")

// SendText sends payload, or leaves it to the outbox of a browser that is behind.
func (c *browserConn) SendText(ctx context.Context, payload string) error {
	if c.outbox == nil {
		return c.wsBase.SendText(ctx, payload)
	}
	return c.outbox.send(payload)
}

// Close closes the browser socket with a WS close code (hub.BrowserCloser), once
// what waits for it has had a moment to go out.
func (c *browserConn) Close(_ context.Context, code int, reason string) error {
	if c.outbox != nil {
		c.outbox.lastWords()
	}
	return c.closeSocket(code, reason)
}

// closeSocket closes the socket. A
// peer that does not answer the close handshake is not waited on past the
// grace: the close carries on in the background, where coder/websocket drops
// the connection once its own handshake timeout passes, so the caller (a viewer
// revoke waits on its closes) is not held by it. That case returns
// errBrowserCloseTimedOut, not a clean nil.
func (b *wsBase) closeSocket(code int, reason string) error {
	done := make(chan error, 1)
	go func() { done <- b.conn.Close(websocket.StatusCode(code), reason) }()
	select {
	case err := <-done:
		return err
	case <-time.After(b.grace()):
		return errBrowserCloseTimedOut
	}
}

func (c *browserConn) serverPrincipal() *serverauth.Principal { return c.principal }

// OnlyWatches implements hub.Watcher.
func (c *browserConn) OnlyWatches() bool { return c.onlyWatches }

// ResumeHolder is who a resume token is given to, or shown by, over this connection.
func (c *browserConn) ResumeHolder() string {
	if c.principal == nil {
		return ""
	}
	return c.principal.Holder()
}

// UtermPrincipal exposes the resolved principal to the hub identity provider
// (used for output redaction / role-scoped broadcasts when a provider is wired).
func (c *browserConn) UtermPrincipal() any {
	if c.principal == nil {
		return nil
	}
	return &hub.Principal{SubjectID: c.principal.SubjectID, TenantID: c.principal.TenantID, Roles: c.principal.Roles.Flags(), Claims: c.principal.Claims}
}
