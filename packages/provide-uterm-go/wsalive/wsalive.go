//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

// Package wsalive finds out that whoever is at the other end of a WebSocket is gone
// without having said so: a computer that sleeps, a network that is no more.
package wsalive

import (
	"context"
	"errors"
	"io"
	"sync/atomic"
	"time"

	"github.com/coder/websocket"

	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/defaults"
)

// DefaultMaxMessageBytes is the whole-message read limit of a watch or
// control client. Independent limits apply to decoded control payloads.
const DefaultMaxMessageBytes = 1 << 20

// MaxMessageBytesLimit is the largest explicit watch or control read limit.
const MaxMessageBytesLimit = 16 << 20

// ValidMessageLimit reports whether the supplied byte count is in range.
func ValidMessageLimit(n int) bool { return n >= 1 && n <= MaxMessageBytesLimit }

// Reason is what a connection is closed with, as [websocket.StatusInternalError], when the
// other end does not answer.
const Reason = "keepalive ping timeout"

// ErrUnanswered is why a read failed whose other end did not answer.
var ErrUnanswered = errors.New(Reason)

// Asking is when the other end is asked whether it is there.
type Asking struct {
	// Every is how long the other end says nothing before it is asked, and before it is
	// asked again.
	Every time.Duration
	// Within is how long it has for its answer.
	Within time.Duration
}

// Usual is asking after 20 seconds and waiting for 20 more, as the reference does.
func Usual() Asking {
	return Asking{Every: defaults.WSPingInterval * time.Second, Within: defaults.WSPingTimeout * time.Second}
}

// Read is conn.Read, asking as is usual.
func Read(ctx context.Context, conn *websocket.Conn) (websocket.MessageType, []byte, error) {
	return Usual().Read(ctx, conn)
}

// Read is conn.Read. While it waits the other end is asked whether it is there, and the
// connection is closed if there is no answer. Who does not read asks nobody, so a reader
// that is slow with what it has read loses no connection by that.
func (a Asking) Read(ctx context.Context, conn *websocket.Conn) (websocket.MessageType, []byte, error) {
	waiting := a.ask(ctx, conn)
	kind, data, err := conn.Read(ctx)
	return kind, data, waiting.over(err)
}

// Reader is conn.Reader, as [Asking.Read] is conn.Read. Only the message's beginning is
// waited for so.
func (a Asking) Reader(ctx context.Context, conn *websocket.Conn) (websocket.MessageType, io.Reader, error) {
	waiting := a.ask(ctx, conn)
	kind, message, err := conn.Reader(ctx)
	return kind, message, waiting.over(err)
}

// wait is one wait for a message.
type wait struct {
	first *time.Timer
	came  chan struct{}
	// settled is set by the first of the two: a message, or the end of what an answer has.
	settled atomic.Bool
}

func (a Asking) ask(ctx context.Context, conn *websocket.Conn) *wait {
	w := &wait{came: make(chan struct{})}
	w.first = time.AfterFunc(a.Every, func() {
		for a.answered(ctx, conn, w) {
			select {
			case <-w.came:
				return
			case <-time.After(a.Every):
			}
		}
	})
	return w
}

// answered asks once. The question is not taken back when a message comes instead of the
// answer: a frame that is written in part ends the connection.
func (a Asking) answered(ctx context.Context, conn *websocket.Conn, w *wait) bool {
	asking, cancel := context.WithTimeout(context.WithoutCancel(ctx), a.Within)
	defer cancel()
	err := conn.Ping(asking)
	if asking.Err() != nil && w.settled.CompareAndSwap(false, true) {
		_ = conn.Close(websocket.StatusInternalError, Reason)
	}
	return err == nil
}

// over ends the wait. err is what it came to.
func (w *wait) over(err error) error {
	w.first.Stop()
	close(w.came)
	if !w.settled.CompareAndSwap(false, true) && err != nil {
		return errors.Join(ErrUnanswered, err)
	}
	return err
}
