//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package cli

import (
	"context"
	"maps"
	"net/http"
	"time"

	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/bridge"
	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/connectors"
	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/server"
	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/serverconfig"
)

// StartSession has a session brought up, and kept up until it is stopped (see
// registry_bringup.go). Unknown id → 404.
//
// It answers at once, as the reference does: a target that does not answer holds nobody
// up, and what becomes of it is said by the session. One that runs, or is being brought
// up, is left alone.
func (r *SessionRegistryImpl) StartSession(ctx context.Context, id string) (*server.SessionStatus, error) {
	r.mu.Lock()
	defer r.mu.Unlock()
	e, ok := r.entries[id]
	if !ok {
		return nil, server.ErrSessionNotFound
	}
	r.startLocked(ctx, e)
	return r.snapshotStatus(e), nil
}

// StartAutoStartSessions brings up every session flagged auto_start, mirroring
// the Python registry bootstrap (registry.start_auto_start_sessions) and the C#
// port's boot step. A port that stores the flag and never acts on it reports a
// never-started session to every client while still echoing auto_start: true on
// the wire.
//
// Each comes up by itself, so one bad session never holds up the others.
//
// It runs once, when the server is listening — see server.Deps.OnStarted, which
// is the single place both `uterm server` and the live-conformance server boot
// through. NewSessionRegistry only seeds sessions as stopped; nothing spawns
// them until this runs.
func (r *SessionRegistryImpl) StartAutoStartSessions(ctx context.Context) {
	r.mu.Lock()
	defer r.mu.Unlock()
	for _, id := range r.order {
		if e := r.entries[id]; e.def.AutoStart {
			r.startLocked(ctx, e)
		}
	}
}

// emptySessionGrace is how long an ephemeral session outlasts its last viewer,
// who may be reloading the page. A function, as for reservedIDWait.
var emptySessionGrace = defaultEmptySessionGrace()

func defaultEmptySessionGrace() time.Duration { return 5 * time.Second }

// RemoveIfDeserted deletes an ephemeral session whose last viewer has gone,
// unless one is back within the grace or another session has the name by then.
// It is what the hub calls (hub.TermHubConfig.OnWorkerEmpty). Port of
// _on_worker_empty.
func (r *SessionRegistryImpl) RemoveIfDeserted(ctx context.Context, id string) error {
	r.mu.Lock()
	e, watched := r.entries[id], r.hub
	passing := e != nil && e.def.Ephemeral
	r.mu.Unlock()
	if !passing {
		return nil
	}
	grace := time.NewTimer(emptySessionGrace)
	defer grace.Stop()
	select {
	case <-grace.C:
	case <-ctx.Done():
		return ctx.Err()
	}
	if watched.BrowserCount(ctx, id) > 0 {
		return nil
	}
	return r.remove(ctx, id, e)
}

// StopSession tears down any live connector and marks the session stopped.
func (r *SessionRegistryImpl) StopSession(ctx context.Context, id string) (*server.SessionStatus, error) {
	r.mu.Lock()
	e, ok := r.entries[id]
	if !ok {
		r.mu.Unlock()
		return nil, server.ErrSessionNotFound
	}
	if e.def.ConnectorType == "external" {
		st := r.snapshotStatus(e)
		r.mu.Unlock()
		return st, nil
	}
	old := takeRunning(e)
	markStopped(e)
	st := r.snapshotStatus(e)
	r.mu.Unlock()
	old.stop(ctx)
	return st, nil
}

// markStopped notes that a session has come to rest. Caller holds r.mu.
func markStopped(e *sessionEntry) {
	e.lifecycle = server.LifecycleStopped
	now := float64(time.Now().UnixNano()) / 1e9
	e.stoppedAt = &now
}

// runningSession is what a session holds while it runs, taken from its entry to be stopped.
type runningSession struct {
	bridge   *bridge.TermBridge
	recorder *sessionRecorder
	keeper   *captureKeeper
	conn     connectors.Connector
	starting *bringUp
	// before and gone are the entry's gone, from before this and of it.
	before, gone chan struct{}
}

// takeRunning detaches what runs of a session, and ends the attempts to bring it up. The
// caller stops it once r.mu, which it holds, is released: stopping waits for the bridge,
// which can be in the middle of a dial against this same server.
func takeRunning(e *sessionEntry) runningSession {
	old := runningSession{e.bridge, e.recorder, e.keeper, e.conn, e.starting, e.gone, make(chan struct{})}
	if e.starting != nil {
		e.starting.cancel()
	}
	e.bridge, e.linked, e.conn, e.starting, e.restartOwed, e.gone = nil, false, nil, nil, false, old.gone
	return old
}

// stop detaches a session from the hub before its connector goes: a worker whose socket
// outlived its terminal would still look leasable, and would keep reconnecting. A dial
// that is under way is not waited for, only by who starts the session again.
func (old runningSession) stop(ctx context.Context) {
	if old.bridge != nil {
		old.bridge.Stop()
	}
	settleRecording(old.recorder)
	saveLastScreen(old.keeper)
	if old.conn != nil {
		_ = old.conn.Stop(ctx)
	}
	if old.gone == nil {
		return
	}
	go func() {
		defer close(old.gone)
		if old.before != nil {
			<-old.before
		}
		if old.starting != nil {
			<-old.starting.done
		}
	}()
}

// settleRecording settles a recording the session's last connection could not
// close (sessionRecorder.settle), once its bridge has stopped and no attempt
// will follow to do it. rec may be nil: a session never recorded.
func settleRecording(rec *sessionRecorder) {
	if rec != nil {
		rec.settle()
	}
}

// Shutdown stops every session, as the reference's registry shutdown stops
// every runtime on the way out: each worker bridge detached, each recording
// its last connection could not close settled, each connector released, also one
// that is still starting if it comes up soon. Call it once the server has
// stopped serving.
func (r *SessionRegistryImpl) Shutdown(ctx context.Context) {
	r.mu.Lock()
	ids := append([]string(nil), r.order...)
	var streams []*externalStreams
	for _, e := range r.entries {
		if e.def.ConnectorType == "external" {
			streams = append(streams, &e.external)
		}
	}
	r.mu.Unlock()
	for _, g := range streams {
		g.retire()
	}
	for _, id := range ids {
		_, _ = r.StopSession(ctx, id)
	}
	r.letGo(ids, leavingTimeout())
}

// RestartSession stops then starts the session.
func (r *SessionRegistryImpl) RestartSession(ctx context.Context, id string) (*server.SessionStatus, error) {
	if _, err := r.StopSession(ctx, id); err != nil {
		return nil, err
	}
	return r.StartSession(ctx, id)
}

// SetMode switches a session's input mode ("hijack"/"open"). Unknown id → 404.
//
// The hub is updated too, and synchronously: it holds its own copy of the mode,
// and that is the copy the REST hijack acquire path reads. Leaving it to reach
// the hub over the worker socket would make a lease taken right after a mode
// change depend on how fast a WebSocket round-trip happened to be.
func (r *SessionRegistryImpl) SetMode(ctx context.Context, id, mode string) (*server.SessionStatus, error) {
	r.mu.Lock()
	e, ok := r.entries[id]
	if !ok {
		r.mu.Unlock()
		return nil, server.ErrSessionNotFound
	}
	if !knownInputMode(mode) {
		r.mu.Unlock()
		return nil, unknownInputMode(id, mode)
	}
	if e.def.ConnectorType == "external" {
		mode = "hijack"
	}
	setModeLocked(e, mode)
	flush := r.setDefinitionLocked(e)
	st := r.snapshotStatus(e)
	r.mu.Unlock()
	if flush != nil {
		flush()
	}
	r.syncHubInputMode(ctx, id, mode)
	return st, nil
}

// setModeLocked puts a session, its connector and its worker bridge in mode, a
// known one. The hub is the caller's, once r.mu, which it holds, is released.
func setModeLocked(e *sessionEntry, mode string) {
	e.inputMode, e.def.InputMode = mode, mode
	if e.conn != nil {
		_ = e.conn.SetMode(mode)
	}
	if e.bridge != nil {
		e.bridge.SetInputMode(mode)
	}
}

// ClearSession clears the emulated screen when a live connector exists, and has
// the hub sent the empty one.
func (r *SessionRegistryImpl) ClearSession(_ context.Context, id string) (*server.SessionStatus, error) {
	r.mu.Lock()
	defer r.mu.Unlock()
	e, ok := r.entries[id]
	if !ok {
		return nil, server.ErrSessionNotFound
	}
	if e.conn != nil {
		_ = e.conn.Clear()
		if _, speaks := e.conn.(connectors.Speaker); !speaks && e.bridge != nil {
			e.bridge.Repaint()
		}
	}
	return r.snapshotStatus(e), nil
}

// AnalyzeSession returns an opaque analysis object. Unknown id → 404.
func (r *SessionRegistryImpl) AnalyzeSession(_ context.Context, id string) (map[string]any, error) {
	r.mu.Lock()
	defer r.mu.Unlock()
	e, ok := r.entries[id]
	if !ok {
		return nil, server.ErrSessionNotFound
	}
	st := r.snapshotStatus(e)
	out := map[string]any{
		"session_id":     id,
		"connected":      st.Connected,
		"connector_type": e.def.ConnectorType,
		"lifecycle":      st.LifecycleState,
	}
	if e.conn != nil {
		out["analysis"] = e.conn.Analysis()
	}
	return out, nil
}

// AnnotateSession records an operator annotation, returning (ts, seq). While the session's recording is open
// the annotation is written into it, as the reference's annotate_session logs
// annotation_data through the runtime's logger; a failed write is returned.
func (r *SessionRegistryImpl) AnnotateSession(_ context.Context, id string, ann server.Annotation) (float64, int, error) {
	r.mu.Lock()
	e, ok := r.entries[id]
	if !ok {
		r.mu.Unlock()
		return 0, 0, server.ErrSessionNotFound
	}
	e.annSeq++
	seq, rec := e.annSeq, e.recorder
	r.mu.Unlock()
	if rec != nil {
		if err := rec.recordAnnotation(ann.Data()); err != nil {
			return 0, 0, err
		}
	}
	return float64(time.Now().UnixNano()) / 1e9, seq, nil
}

// defaultConnect builds the real connector for a session definition from the
// connectors package and starts it. Every builtin type (shell/ssh/telnet/
// websocket) yields a live connector; a build error (unknown type, bad config)
// or a dial error surfaces to StartSession as last_error.
func defaultConnect(ctx context.Context, def serverconfig.SessionDefinition) (connectors.Connector, error) {
	return connectPrepared(ctx, def, nil)
}

// isCapture reports whether def shows a terminal that is somebody else's.
func isCapture(def serverconfig.SessionDefinition) bool { return def.ConnectorType == "pty_capture" }

// withCaptureSocketMode is def with the server's capture socket mode in the
// config a pty_capture connector is built from, over anything the stored
// config says: who may connect to a socket this server binds is not a
// session's to widen. The stored definition is left as it is, so the mode is
// never written to a kept session's file. Any other connector is given def
// unchanged. Port of the reference runtime's _effective_connector_config.
func withCaptureSocketMode(def serverconfig.SessionDefinition, mode int) serverconfig.SessionDefinition {
	if !isCapture(def) {
		return def
	}
	config := maps.Clone(def.ConnectorConfig)
	if config == nil {
		config = map[string]any{}
	}
	config["socket_mode"] = mode
	def.ConnectorConfig = config
	return def
}

// withUshellWeb hands a ushell session's connector what makes its requests, over anything
// that its stored config says.
func withUshellWeb(def serverconfig.SessionDefinition, web http.RoundTripper) serverconfig.SessionDefinition {
	if def.ConnectorType != "ushell" {
		return def
	}
	def.ConnectorConfig = map[string]any{connectors.UshellWebKey: web, "input_mode": def.InputMode}
	return def
}

// connectPrepared is defaultConnect with prepare, when given, run on the
// built connector before it starts: the registry's prepareCapture, which
// readies a kept capture session (its scrollback, and the screen a restart
// left) while nothing can yet draw on it.
func connectPrepared(
	ctx context.Context, def serverconfig.SessionDefinition, prepare func(string, connectors.Connector),
) (connectors.Connector, error) {
	conn, err := connectors.Build(def.SessionID, def.DisplayName, def.ConnectorType, def.ConnectorConfig)
	if err != nil {
		return nil, err
	}
	if prepare != nil {
		prepare(def.SessionID, conn)
	}
	if err := conn.Start(ctx); err != nil {
		return nil, err
	}
	return conn, nil
}
