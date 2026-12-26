//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package wsalive_test

import (
	"context"
	"testing"
	"time"

	"github.com/coder/websocket"

	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/wsalive"
)

// slow is longer than it takes until a connection is looked at, several times.
const slow = 1500 * time.Millisecond

func TestHandingToOneThatTakesItsTime(t *testing.T) {
	t.Parallel()
	conn := with(t, func(ctx context.Context, peer *websocket.Conn) { <-peer.CloseRead(ctx).Done() })
	to := make(chan string)
	go func() { time.Sleep(slow); <-to }()
	if !wsalive.Hand(t.Context(), conn, to, "a word") {
		t.Error("nobody has taken it")
	}
}

// A connection that takes nothing for longer than a question may take is not lost.
func TestHandingWhileTheOtherEndTakesNothing(t *testing.T) {
	t.Parallel()
	over := make(chan struct{})
	defer close(over)
	conn := with(t, func(context.Context, *websocket.Conn) { <-over })
	go func() {
		for much := make([]byte, 1<<16); conn.Write(t.Context(), websocket.MessageBinary, much) == nil; { //nolint:revive // until it is full
		}
	}()
	to := make(chan string)
	go func() { time.Sleep(7 * time.Second); <-to }()
	if !wsalive.Hand(t.Context(), conn, to, "a word") {
		t.Error("nobody has taken it")
	}
}

func TestHandingEndsWithTheConnection(t *testing.T) {
	t.Parallel()
	conn := with(t, func(context.Context, *websocket.Conn) {}) // and hangs up
	began := time.Now()
	if wsalive.Hand(t.Context(), conn, make(chan string), "a word") {
		t.Error("somebody has taken it")
	}
	if took := time.Since(began); took > slow {
		t.Errorf("it took %s", took)
	}
}

func TestHandingEndsWithItsContext(t *testing.T) {
	t.Parallel()
	conn := with(t, func(ctx context.Context, peer *websocket.Conn) { <-peer.CloseRead(ctx).Done() })
	ctx, stop := context.WithTimeout(t.Context(), 50*time.Millisecond)
	defer stop()
	if wsalive.Hand(ctx, conn, make(chan string), "a word") {
		t.Error("somebody has taken it")
	}
}
