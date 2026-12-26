//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package cli

import (
	"context"

	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/bridge"
	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/connectors"
	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/egress"
	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/hub"
	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/server"
)

// The hub link: what turns a configured session into a worker.
//
// A session the server hosts is two things at once — a live connector holding a
// terminal open, and a worker the hub can address. The reference builds both in
// one place (HostedSessionRuntime._run: start the connector, then dial its own
// /ws/worker/{session_id}/term), and everything the hub does to a session goes
// through the second one. The lease manager, in particular, refuses to grant a
// hijack on a worker it has no socket to (hub.HijackLeaseManager.TryAcquireRest
// returns "no_worker"), because a lease that could not pause the worker would
// let an operator type into a terminal that automation was still driving.
//
// This port had only the first half: StartAutoStartSessions brought the
// connector up and nothing registered it with the hub, so every acquire on the
// configured session answered 409 "No worker connected for this session." —
// the right refusal for the state the server was in, and the wrong state.

// SetHubLink wires the registry to the hub every started session attaches to.
// ctx bounds the lifetime of the worker bridges: cancelling it (server
// shutdown) stops them reconnecting.
//
// managerURL is the base URL the worker dials back on — the server's own
// public_base_url, because a hosted session's worker socket is a client of the
// same server that hosts it. workerToken is the hub's worker bearer token, sent
// on the handshake when the deployment configures one.
//
// Safe to call once, at server boot, before anything is started.
func (r *SessionRegistryImpl) SetHubLink(ctx context.Context, h *hub.TermHub, managerURL, workerToken string) {
	r.mu.Lock()
	defer r.mu.Unlock()
	r.bridgeCtx = ctx
	r.hub = h
	r.managerURL = managerURL
	r.workerToken = workerToken
}

// newWorkerBridge builds the worker-side bridge for a started session, or nil
// when no hub link is wired (the registry is usable standalone, and tests that
// never registered a hub get the old connector-only behaviour). Caller holds
// r.mu.
func (r *SessionRegistryImpl) newWorkerBridge(e *sessionEntry) *bridge.TermBridge {
	if r.hub == nil || r.managerURL == "" || r.bridgeCtx == nil || e.conn == nil {
		return nil
	}
	cfg := bridge.Config{
		Worker:      &sessionWorker{conn: e.conn},
		WorkerID:    e.def.SessionID,
		ManagerURL:  r.managerURL,
		InputMode:   e.inputMode,
		BearerToken: r.workerToken,
		// The Go emulator decodes CP437 itself, so the bridge carries raw
		// bytes through byte-faithfully rather than decoding them twice.
		Encoding: "latin-1",
		// A capture's screen is read only when somebody looks: the reference's
		// connector sends what was printed and no screen.
		ScreensOnRequest: isCapture(e.def),
	}
	link := &hubLink{registry: r, entry: e}
	cfg.GaveUp = link.gaveUp
	if e.waits != nil {
		cfg.NextWait = e.waits.next
	}
	watching, settles := r.observersFor(e)
	cfg.Observer, cfg.RecordScreens = append(multiObserver{link}, watching...), settles
	link.bridge = bridge.New(cfg)
	if speaker, speaks := e.conn.(connectors.Speaker); speaks {
		speaker.Listen(link.bridge.Say)
	}
	return link.bridge
}

// hubLink keeps the status of a session by what becomes of its worker bridge, until the
// session has another bridge or none.
type hubLink struct {
	bridge.NopObserver
	registry *SessionRegistryImpl
	entry    *sessionEntry
	bridge   *bridge.TermBridge
}

// update changes the entry, unless the session has moved on.
func (l *hubLink) update(change func(e *sessionEntry)) {
	l.registry.mu.Lock()
	defer l.registry.mu.Unlock()
	if l.entry.bridge == l.bridge {
		change(l.entry)
	}
}

// AttemptStarted implements [bridge.Observer].
func (l *hubLink) AttemptStarted() {
	l.update(func(e *sessionEntry) { e.lifecycle = server.LifecycleStarting })
}

// Connected implements [bridge.Observer]. What the session recovered from is forgotten.
func (l *hubLink) Connected() error {
	l.update(func(e *sessionEntry) {
		e.lifecycle, e.linked, e.lastErr = server.LifecycleRunning, true, nil
		if speaker, speaks := e.conn.(connectors.Speaker); speaks {
			// It is put back in the session's own mode, whatever was typed before.
			_ = speaker.SetMode(e.inputMode)
		}
	})
	return nil
}

// AttemptEnded implements [bridge.Observer].
func (l *hubLink) AttemptEnded(err error) {
	l.update(func(e *sessionEntry) {
		e.linked = false
		if err != nil {
			e.lifecycle, e.lastErr = server.LifecycleError, shownError(err)
		}
	})
}

// gaveUp stops a session whose bridge did: its program or its peer is gone, which is
// not started again, since that would run its command once more, or the hub refuses it.
func (l *hubLink) gaveUp(why error) {
	var old runningSession
	l.update(func(e *sessionEntry) {
		old = takeRunning(e)
		markStopped(e)
		e.lastErr = shownError(why)
	})
	old.bridge = nil // It has stopped, and this is its own call.
	old.stop(context.Background())
}

// shownError is err for a status: it can quote what the connector was given.
func shownError(err error) *string {
	text := recordingRedactor(true)(egress.ErrorText(err))
	return &text
}

// observersFor returns what watches a session's bridge besides its status, and whether
// the bridge runs a settle loop. Caller holds r.mu.
func (r *SessionRegistryImpl) observersFor(e *sessionEntry) (multiObserver, bool) {
	var observers multiObserver
	settles := false
	// Appended only when there is one: a nil *sessionRecorder in the
	// interface would be a non-nil Observer.
	if rec := r.recorderFor(e); rec != nil {
		observers = append(observers, rec)
		// The settle loop runs only for a session that records its own
		// screen (recording.screen_interval_s): one that does not gets no
		// ticker at all.
		settles = rec.recordsScreens()
	}
	if keeper := r.keeperFor(e); keeper != nil {
		// A kept capture session's screen is saved on the same trigger,
		// recorded or not.
		observers = append(observers, keeper)
		settles = true
	}
	return observers, settles
}

// startWorkerBridge attaches a started session to the hub. Caller holds r.mu:
// bridge.Start only records state and spawns the connect goroutine, so it never
// blocks under the lock, and the dial it goes on to perform runs on that
// goroutine rather than on the caller's.
//
// The bridge's lifetime context is the one SetHubLink was given, never the
// caller's: a request context is cancelled when the request that started the
// session returns, which would tear the worker down moments after it attached.
// A registry with no hub link never reaches that context, because there is no
// bridge to give it to.
func (r *SessionRegistryImpl) startWorkerBridge(e *sessionEntry) {
	if e.bridge != nil {
		return
	}
	br := r.newWorkerBridge(e)
	if br == nil {
		return
	}
	e.bridge = br
	e.lifecycle = server.LifecycleStarting
	br.Start(r.bridgeCtx)
}

// syncHubInputMode mirrors a session's input-mode change onto the hub, which is
// where the REST acquire path reads it from. Port of the reference's
// registry.set_mode, which updates the hub synchronously "so REST acquire
// checks see the new mode immediately" rather than waiting for the worker
// socket to carry it — and which force-releases any live lease on the way back
// to open, so a session everybody may type into is not still held by somebody.
func (r *SessionRegistryImpl) syncHubInputMode(ctx context.Context, id, mode string) {
	r.mu.Lock()
	h := r.hub
	r.mu.Unlock()
	if h == nil {
		return
	}
	if mode == "open" {
		_, _ = h.ForceReleaseHijack(ctx, id)
	}
	_, _, _ = h.SetInputMode(ctx, id, mode)
}

// WorkersAttached reports whether every auto_start session has both come up and
// attached itself to the hub — the sense in which a server is ready to be asked
// for a lease. A registry with no hub link reports on the connectors alone.
func (r *SessionRegistryImpl) WorkersAttached() bool {
	r.mu.Lock()
	h := r.hub
	ids := make([]string, 0, len(r.order))
	for _, id := range r.order {
		e := r.entries[id]
		if !e.def.AutoStart {
			continue
		}
		if e.lifecycle != server.LifecycleRunning {
			r.mu.Unlock()
			return false
		}
		ids = append(ids, id)
	}
	r.mu.Unlock()
	if h == nil {
		return true
	}
	for _, id := range ids {
		// Both halves of "the hub can speak for this session": a socket to reach
		// it on, and the worker_hello that says what mode it is in. The socket
		// alone is not enough — it attaches before the hello is read, and a
		// lease asked for in that window is granted against the hub's "hijack"
		// default rather than against the session's configured mode.
		if !h.HasWorkerSocket(id) || !h.HasWorkerHello(id) {
			return false
		}
	}
	return true
}
