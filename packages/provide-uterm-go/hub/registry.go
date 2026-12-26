//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package hub

import (
	"fmt"
	"io"
	"slices"
	"sort"
	"sync"

	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/gui"
)

// ErrWorkerNotFound is returned by [WorkerRegistry.Require] for an unknown
// worker. It wraps the worker id (the Go analogue of the Python
// “KeyError(worker_id)“); callers can read the id via [ErrWorkerNotFound.WorkerID].
type ErrWorkerNotFound struct {
	WorkerID string
}

func (e *ErrWorkerNotFound) Error() string {
	return fmt.Sprintf("worker not found: %q", e.WorkerID)
}

// WorkerRegistry is an in-memory registry of attached workers keyed by
// worker id. Port of provide.uterm.server.bridge.hub.registry.WorkerRegistry.
//
// The Python registry takes no locks and relies on the hub lock for
// coordination. This port guards its own map with an RWMutex so the registry
// is independently safe under `go test -race`; mutation of the returned
// [WorkerTermState] fields is still expected to be serialised by the composing
// hub's shared mutex, exactly as in Python.
type WorkerRegistry struct {
	mu      sync.RWMutex
	workers map[string]*WorkerTermState
	ends    map[string][]*sessionEnd // whoever waits for a session's end, by its id

	// OnSessionCreated is told of a session that was made, and OnSessionChanged of one
	// that is another's now, is seen by others or is no more. They are set before
	// anything is served; nil is for nobody.
	OnSessionCreated, OnSessionChanged func(sessionID string)

	// Now is the clock that idle workers are judged by. A worker that is new was active
	// just now, not at the beginning of time.
	Now func() float64
}

// sessionEnd is told of the end of one session, once.
type sessionEnd struct {
	over chan struct{}
	once sync.Once
}

// NewWorkerRegistry returns an empty registry.
func NewWorkerRegistry() *WorkerRegistry {
	return &WorkerRegistry{workers: map[string]*WorkerTermState{}, ends: map[string][]*sessionEnd{}}
}

// Get returns the state for workerID, or nil if unknown.
func (r *WorkerRegistry) Get(workerID string) *WorkerTermState {
	r.mu.RLock()
	defer r.mu.RUnlock()
	return r.workers[workerID]
}

// Require returns the state for workerID, or an [ErrWorkerNotFound] if absent.
func (r *WorkerRegistry) Require(workerID string) (*WorkerTermState, error) {
	r.mu.RLock()
	defer r.mu.RUnlock()
	st, ok := r.workers[workerID]
	if !ok {
		return nil, &ErrWorkerNotFound{WorkerID: workerID}
	}
	return st, nil
}

// Put inserts or replaces the state for workerID.
func (r *WorkerRegistry) Put(workerID string, state *WorkerTermState) {
	r.mu.Lock()
	defer r.mu.Unlock()
	r.workers[workerID] = state
}

// SetDefault returns the existing state for workerID, or inserts state and
// returns it. Mirrors dict.setdefault.
func (r *WorkerRegistry) SetDefault(workerID string, state *WorkerTermState) *WorkerTermState {
	r.mu.Lock()
	defer r.mu.Unlock()
	if existing, ok := r.workers[workerID]; ok {
		return existing
	}
	return r.addLocked(workerID, state)
}

// addLocked adds a worker that is new. The caller holds r.mu.
func (r *WorkerRegistry) addLocked(workerID string, state *WorkerTermState) *WorkerTermState {
	if r.Now != nil {
		state.LastActivityAt = r.Now()
	}
	r.workers[workerID] = state
	return state
}

// Pop removes and returns the state for workerID, or nil if absent. Its console is
// closed.
func (r *WorkerRegistry) Pop(workerID string) *WorkerTermState {
	r.mu.Lock()
	st := r.workers[workerID]
	delete(r.workers, workerID)
	console := takeConsole(st)
	r.mu.Unlock()
	closeConsole(console)
	return st
}

// Discard removes workerID if present and reports whether it was removed.
func (r *WorkerRegistry) Discard(workerID string) bool { return r.Pop(workerID) != nil }

// takeConsole lets go of the console attached to st. Caller holds r.mu.
func takeConsole(st *WorkerTermState) gui.GraphicalSession {
	if st == nil {
		return nil
	}
	console := st.GraphicalSession
	st.GraphicalSession = nil
	return console
}

// closeConsole ends the connection that the server holds to a console, if it holds
// one.
func closeConsole(console gui.GraphicalSession) {
	if closer, is := console.(io.Closer); is {
		_ = closer.Close()
	}
}

// Console is the graphical console attached to workerID, or nil.
func (r *WorkerRegistry) Console(workerID string) gui.GraphicalSession {
	r.mu.RLock()
	defer r.mu.RUnlock()
	if st := r.workers[workerID]; st != nil {
		return st.GraphicalSession
	}
	return nil
}

// AttachConsole attaches console to workerID in place of the one that is, which it
// closes. If over is closed, as [WorkerRegistry.UntilSessionEnds] does, the session
// it was meant for is no more: then console is closed, and the answer false.
func (r *WorkerRegistry) AttachConsole(workerID string, console gui.GraphicalSession, over <-chan struct{}) bool {
	r.mu.Lock()
	select {
	case <-over:
		r.mu.Unlock()
		closeConsole(console)
		return false
	default:
	}
	st := r.workers[workerID]
	if st == nil {
		st = r.addLocked(workerID, NewWorkerTermState())
	}
	previous := takeConsole(st)
	st.GraphicalSession = console
	r.mu.Unlock()
	closeConsole(previous)
	return true
}

// UntilSessionEnds returns a channel that is closed if the session of workerID is
// deleted before stop is called.
func (r *WorkerRegistry) UntilSessionEnds(workerID string) (over <-chan struct{}, stop func()) {
	end := &sessionEnd{over: make(chan struct{})}
	r.mu.Lock()
	defer r.mu.Unlock()
	r.ends[workerID] = append(r.ends[workerID], end)
	return end.over, func() {
		r.mu.Lock()
		defer r.mu.Unlock()
		if r.ends[workerID] = slices.DeleteFunc(r.ends[workerID], func(one *sessionEnd) bool { return one == end }); len(r.ends[workerID]) == 0 {
			delete(r.ends, workerID)
		}
	}
}

// SessionCreated says that there is a session with that id from now on.
func (r *WorkerRegistry) SessionCreated(sessionID string) {
	if r.OnSessionCreated != nil {
		r.OnSessionCreated(sessionID)
	}
}

// SessionChanged says that the session is another's now, or is seen by others.
func (r *WorkerRegistry) SessionChanged(sessionID string) {
	if r.OnSessionChanged != nil {
		r.OnSessionChanged(sessionID)
	}
}

// EndSession closes the graphical consoles of a session that is no more. The state
// stays for as long as somebody is at the terminal, and the next session under the id
// takes it over; the console it must not take over. Port of end_session.
func (r *WorkerRegistry) EndSession(workerID string) {
	r.mu.Lock()
	console := takeConsole(r.workers[workerID])
	for _, end := range r.ends[workerID] {
		end.once.Do(func() { close(end.over) })
	}
	r.mu.Unlock()
	closeConsole(console)
	r.SessionChanged(workerID) // its links are gone with it
}

// Contains reports whether workerID is registered.
func (r *WorkerRegistry) Contains(workerID string) bool {
	r.mu.RLock()
	defer r.mu.RUnlock()
	_, ok := r.workers[workerID]
	return ok
}

// All returns a snapshot list of all registered worker states (unordered).
func (r *WorkerRegistry) All() []*WorkerTermState {
	r.mu.RLock()
	defer r.mu.RUnlock()
	out := make([]*WorkerTermState, 0, len(r.workers))
	for _, st := range r.workers {
		out = append(out, st)
	}
	return out
}

// Keys returns a sorted snapshot of all registered worker ids.
//
// Deviation: Python returns keys in dict insertion order. Go map iteration is
// unordered, so this port sorts the keys for a deterministic snapshot; callers
// must not rely on insertion order (none in the ported scope do).
func (r *WorkerRegistry) Keys() []string {
	r.mu.RLock()
	defer r.mu.RUnlock()
	out := make([]string, 0, len(r.workers))
	for k := range r.workers {
		out = append(out, k)
	}
	sort.Strings(out)
	return out
}

// Len returns the number of registered workers.
func (r *WorkerRegistry) Len() int {
	r.mu.RLock()
	defer r.mu.RUnlock()
	return len(r.workers)
}
