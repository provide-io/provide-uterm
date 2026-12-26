//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package wsalive

import (
	"context"
	"errors"
	"time"

	"github.com/coder/websocket"
)

// lookEvery is how often a connection that nobody reads is looked at.
const lookEvery = 400 * time.Millisecond

// Hand gives value to whoever takes it from to. That may take long, and meanwhile nobody
// reads conn, so nobody would notice its end: it is looked at. Hand returns false when conn
// is lost, or ctx has ended, and nobody has taken value.
func Hand[T any](ctx context.Context, conn *websocket.Conn, to chan<- T, value T) bool {
	waiting, stop := context.WithCancel(ctx)
	defer stop()
	defer time.AfterFunc(lookEvery, func() { Usual().look(waiting, stop, conn) }).Stop()
	select {
	case to <- value:
		return true
	case <-waiting.Done():
		return false
	}
}

// look calls lost when conn is, and returns when ctx ends. Whoever is gone answers what is
// first written with a reset, and the next writing fails. The answers wait until conn is
// read again. One that takes nothing any more is not lost: a question that waits for its
// turn is given up, and says nothing about the connection.
func (a Asking) look(ctx context.Context, lost func(), conn *websocket.Conn) {
	for ctx.Err() == nil {
		go func() {
			asking, cancel := context.WithTimeout(context.WithoutCancel(ctx), a.Within)
			defer cancel()
			if err := conn.Ping(asking); err != nil && !errors.Is(err, context.DeadlineExceeded) {
				lost()
			}
		}()
		select {
		case <-ctx.Done():
		case <-time.After(lookEvery):
		}
	}
}
