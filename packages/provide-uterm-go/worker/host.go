//go:build unix

//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package worker

import (
	"context"
	"errors"
	"os"
	"sync"

	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/session"
)

// Host is the owning application's handle. It never occupies the interactive
// attachment slot. The final snapshot remains available after Wait.
type Host struct {
	code     int
	terminal *terminal
	ctx      context.Context
	cancel   context.CancelCauseFunc
	done     chan struct{}
	err      error
	// Keep in-flight local operations from using a recycled file descriptor.
	lifetime sync.RWMutex
}

// Start validates and binds the worker, starts the PTY, and returns a handle.
// Cancellation of ctx also stops the worker. Use Wait to observe its exit.
func Start(ctx context.Context, cfg Config) (*Host, error) {
	h := &Host{done: make(chan struct{})}
	ready := make(chan struct{})
	go func() {
		defer close(h.done)
		h.err = h.run(ctx, cfg, ready)
	}()
	select {
	case <-ready:
		return h, nil
	case <-h.done:
		return nil, h.err
	}
}

// Wait returns the program's exit error, or the cancellation cause.
func (h *Host) Wait() error { <-h.done; return h.err }

// Shutdown stops the child and waits for the PTY and socket to be released.
func (h *Host) Shutdown(ctx context.Context) error {
	h.cancel(context.Canceled)
	select {
	case <-h.done:
		if errors.Is(h.err, context.Canceled) {
			return nil
		}
		return h.err
	case <-ctx.Done():
		return ctx.Err()
	}
}

// Snapshot returns the local, unfiltered terminal screen.
func (h *Host) Snapshot() session.Snapshot {
	t := h.terminal
	t.mu.Lock()
	defer t.mu.Unlock()
	return t.emu.GetSnapshot()
}

// Attached reports whether the interactive local connection is occupied.
func (h *Host) Attached() bool {
	t := h.terminal
	t.mu.Lock()
	defer t.mu.Unlock()
	return t.local != nil
}

// Send writes directly to the PTY without a hub round-trip.
func (h *Host) Send(ctx context.Context, data []byte) error {
	h.lifetime.RLock()
	defer h.lifetime.RUnlock()
	if h.ctx.Err() != nil {
		return os.ErrClosed
	}
	ctx, cancel := context.WithCancel(ctx)
	defer cancel()
	stop := context.AfterFunc(h.ctx, cancel)
	defer stop()
	return h.terminal.Send(ctx, string(data))
}

// Resize changes the PTY and both local and remote emulators together.
func (h *Host) Resize(cols, rows int) error {
	h.lifetime.RLock()
	defer h.lifetime.RUnlock()
	if h.ctx.Err() != nil {
		return os.ErrClosed
	}
	return h.terminal.SetSize(h.ctx, cols, rows)
}

// ExitCode reports the child's exit status after Wait. A signalled child
// is reported as 128 plus its signal number on Unix.
func (h *Host) ExitCode() (int, bool) {
	select {
	case <-h.done:
		return h.code, true
	default:
		return 0, false
	}
}
