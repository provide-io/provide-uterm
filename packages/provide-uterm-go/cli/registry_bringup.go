//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package cli

import (
	"context"
	"errors"
	"io/fs"
	"reflect"
	"syscall"
	"time"

	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/egress"
	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/internal/diagnostics"
	uptty "github.com/provide-io/provide-uterm/packages/provide-uterm-go/pty"
	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/server"
	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/transports"
)

// The run loop of a hosted session, as the reference's HostedSessionRuntime._run has it: a
// session whose other side cannot be reached is tried again, until it is there or the
// session is stopped. Its first half is here, until the connector is up; the second is
// the worker bridge's, which connects the session to the hub as often as it takes. Both
// wait by the same retryWaits. What a connector was once connected to and has lost is not
// dialled again: a program would run once more (hubLink.gaveUp).

// retryBackoff is how long a session waits before each further attempt; the last wait
// stays. Port of _run's backoff_s.
func retryBackoff() []time.Duration {
	return []time.Duration{250 * time.Millisecond, 500 * time.Millisecond, time.Second, 2 * time.Second, 5 * time.Second}
}

// retryWaits counts the attempts of one start of a session. One goroutine at a time uses
// it: what brings the connector up, then the worker bridge.
type retryWaits struct {
	after []time.Duration
	tried int
}

// next is how long to wait before the next attempt.
func (w *retryWaits) next() time.Duration {
	wait := w.after[min(w.tried, len(w.after)-1)]
	w.tried++
	return wait
}

// bringUp is the attempts to get a connector for a session that was started.
type bringUp struct {
	id     string
	cancel context.CancelFunc
	// done is closed when it has ended, and holds no connector that is not the session's.
	done chan struct{}
}

// startLocked begins to bring a session up, unless it runs or is coming up. Caller holds
// r.mu. The end of ctx, a request's perhaps, does not end it.
func (r *SessionRegistryImpl) startLocked(ctx context.Context, e *sessionEntry) {
	if e.def.ConnectorType == "external" || e.starting != nil || (e.conn != nil && e.conn.IsConnected()) {
		return
	}
	// Of a session that ended a moment ago, or whose bridge gave up.
	old := takeRunning(e)
	unbound := context.WithoutCancel(ctx)
	ctx, cancel := context.WithCancel(unbound)
	up := &bringUp{id: e.def.SessionID, cancel: cancel, done: make(chan struct{})}
	e.starting, e.waits = up, &retryWaits{after: r.retryAfter}
	e.lifecycle, e.stoppedAt, e.lastErr = server.LifecycleStarting, nil, nil
	go func() {
		defer close(up.done)
		defer cancel()
		old.stop(unbound)
		// Never two at once: the last one may still hold the socket this one is to have.
		select {
		case <-old.gone:
			r.keepTrying(ctx, e, up)
		case <-ctx.Done():
		}
	}()
}

// keepTrying makes one attempt after another, until one succeeds, no other can, or up is
// not what brings the session up any more: it was stopped, deleted or started anew.
func (r *SessionRegistryImpl) keepTrying(ctx context.Context, e *sessionEntry, up *bringUp) {
	logger := diagnostics.GetLogger(ctx, "provide.uterm.server.runtime")
	for {
		wait, err := r.tryOnce(ctx, e, up)
		if err == nil {
			return
		}
		shown := *shownError(err)
		if wait == 0 {
			logger.Error("hosted_session_runtime_permanent_failure", "session_id", up.id, "error", shown)
			return
		}
		logger.Warn("hosted_session_runtime_failed", "session_id", up.id, "error", shown)
		timer := time.NewTimer(wait)
		select {
		case <-timer.C:
		case <-ctx.Done():
			timer.Stop()
			return
		}
	}
}

// tryOnce is one attempt. It returns what it failed with, and how long to wait before the
// next, 0 for a session that has come to rest; nil when nothing is left to do.
func (r *SessionRegistryImpl) tryOnce(ctx context.Context, e *sessionEntry, up *bringUp) (time.Duration, error) {
	r.mu.Lock()
	if e.starting != up {
		r.mu.Unlock()
		return 0, nil
	}
	e.lifecycle = server.LifecycleStarting
	// Read each time: a change made since the last attempt counts.
	def, connect := e.def, r.connect
	r.mu.Unlock()

	conn, err := connect(ctx, def)

	r.mu.Lock()
	if e.starting != up {
		r.mu.Unlock()
		if conn != nil {
			_ = conn.Stop(context.WithoutCancel(ctx))
		}
		return 0, nil
	}
	defer r.mu.Unlock()
	if err != nil {
		e.lastErr = shownError(err)
		if isFinal(err) {
			e.starting = nil
			markStopped(e)
			return 0, err
		}
		e.lifecycle = server.LifecycleError
		return e.waits.next(), err
	}
	e.starting = nil
	e.lastErr = nil
	e.conn = conn // may be nil for "no live connector" types
	// A PATCH during the dial stored a config that this was not built from.
	e.restartOwed = conn != nil && !reflect.DeepEqual(def.ConnectorConfig, e.def.ConnectorConfig)
	if e.inputMode != def.InputMode {
		setModeLocked(e, e.inputMode)
	}
	e.lifecycle = server.LifecycleRunning
	if keeper := r.keeperFor(e); keeper != nil {
		keeper.attach(conn)
		// Painted back by a connector that started; one that failed left it
		// for the next start.
		r.capture.RestoreDone(up.id)
	}
	// Attach the session to the hub, the second half of what the reference's
	// HostedSessionRuntime does on start: without a worker socket the hub has
	// nothing to pause, and every hijack acquire is refused "no_worker".
	r.startWorkerBridge(e)
	return 0, nil
}

// isFinal reports whether a session that could not be brought up for err could not be the
// next time either: its settings are no use, its target is forbidden or will not have us,
// or its program cannot be run. Port of _classify_run_error, whose program "ended" when it
// could not be run.
func isFinal(err error) bool {
	var (
		settings  *transports.SettingsError
		forbidden *egress.BlockedError
		nobody    *uptty.UidMapError
		answered  *transports.HandshakeError
		unrun     *fs.PathError
	)
	switch {
	case errors.As(err, &settings), errors.As(err, &forbidden), errors.As(err, &nobody):
		return true
	case errors.As(err, &answered):
		return answered.Refused()
	case errors.As(err, &unrun) && unrun.Op == "fork/exec":
		// Without room for another process there may be some later.
		return !errors.Is(err, syscall.EAGAIN) && !errors.Is(err, syscall.ENOMEM)
	default:
		return false
	}
}

// leavingTimeout is how long a shutdown waits for connectors that are still starting.
func leavingTimeout() time.Duration { return 5 * time.Second }

// letGo waits until nothing is left of the stopped sessions named, for so long at most.
func (r *SessionRegistryImpl) letGo(ids []string, within time.Duration) {
	r.mu.Lock()
	var leaving []chan struct{}
	for _, id := range ids {
		if e := r.entries[id]; e != nil && e.gone != nil {
			leaving = append(leaving, e.gone)
		}
	}
	r.mu.Unlock()
	late := time.After(within)
	for _, gone := range leaving {
		select {
		case <-gone:
		case <-late:
			return
		}
	}
}
