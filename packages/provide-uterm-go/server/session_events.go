//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package server

import (
	"context"
	"errors"
	"net/http"
	"time"

	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/hub"
)

// A session's events reach a reader by four ways besides the webhooks: the ring
// here, the long-poll here, the stream (routes_sse.go) and the lease's own
// events (bridge_rest.go). All of them show what the output policy lets the
// reader's role read, and nothing when the policy cannot be asked.

// redactedEvents returns the worker's events as the output policy lets the
// caller of r read them, or writes the refusal and returns ok=false.
func (s *Server) redactedEvents(
	w http.ResponseWriter, r *http.Request, workerID string, events []map[string]any,
) ([]map[string]any, bool) {
	redacted, err := s.deps.Hub.Router.RedactEventsForRecipient(
		r.Context(), workerID, events, s.readerOf(r, workerID))
	if err != nil {
		s.withholdEvents(w, workerID, err)
		return nil, false
	}
	return redacted, true
}

// withholdEvents answers a reader whose output policy could not be asked.
func (s *Server) withholdEvents(w http.ResponseWriter, workerID string, err error) {
	s.logger.Warn("events_output_policy_unavailable", "worker_id", workerID, "error", err.Error())
	detailError(w, http.StatusServiceUnavailable, outputPolicyUnavailable)
}

// eventSource is a reader's subscription to a session's events and its view of
// them. Close it when done.
type eventSource struct {
	*hub.Subscription
	view  *hub.EventView // nil = no output policy; the bus matches the pattern
	Close func()
}

// show returns event as the reader may see it, or nil when it does not match.
func (e *eventSource) show(ctx context.Context, event map[string]any) (map[string]any, error) {
	if e.view == nil {
		return event, nil
	}
	return e.view.Show(ctx, event)
}

// viewFor is how the caller of r may see a session's events, nil when that is as they
// are; or the refusal is written, and ok is false.
func (s *Server) viewFor(w http.ResponseWriter, r *http.Request, id string, pattern *string) (view *hub.EventView, ok bool) {
	view, err := s.deps.Hub.Router.EventView(r.Context(), id, s.readerOf(r, id), pattern)
	if err != nil {
		s.withholdEvents(w, id, err)
	}
	return view, err == nil
}

// openEvents subscribes the caller of r to a session's events, or writes the
// refusal and returns ok=false. The pattern goes to the view when a policy
// applies: the bus would match what the policy hides.
func (s *Server) openEvents(
	w http.ResponseWriter, r *http.Request, bus *hub.EventBus, id string, pattern *string,
) (*eventSource, bool) {
	view, ok := s.viewFor(w, r, id, pattern)
	if !ok {
		return nil, false
	}
	if view != nil {
		pattern = nil
	}
	var eventTypes []string // nil is every type
	if et := r.URL.Query().Get("event_types"); et != "" {
		eventTypes = splitCSV(et)
	}
	sub, cancel, err := bus.Watch(id, eventTypes, pattern)
	if err != nil {
		s.refuseWatcher(w, id, err)
		return nil, false
	}
	return &eventSource{Subscription: sub, view: view, Close: cancel}, true
}

// refuseWatcher answers a reader whom the bus does not take.
func (s *Server) refuseWatcher(w http.ResponseWriter, id string, err error) {
	if errors.Is(err, hub.ErrTooManyWatchers) {
		detailError(w, http.StatusTooManyRequests, err.Error())
		return
	}
	s.hideError(w, detailError, http.StatusInternalServerError, eventsFailed, "session_watch_failed", err, "session_id", id)
}

func (s *Server) handleSessionEvents(w http.ResponseWriter, r *http.Request) {
	id, ok := s.readableSession(w, r)
	if !ok {
		return
	}
	limit, ok := boundedQueryInt(w, r, "limit", 100, 1, 500)
	if !ok {
		return
	}
	events, ok := s.redactedEvents(w, r, id, s.deps.Hub.GetRecentEvents(r.Context(), id, limit))
	if !ok {
		return
	}
	writeJSON(w, http.StatusOK, events)
}

func (s *Server) handleWatchSessionEvents(w http.ResponseWriter, r *http.Request) {
	id, ok := s.readableSession(w, r)
	if !ok {
		return
	}
	pattern, ok := watchPattern(w, r)
	if !ok {
		return
	}
	timeoutMS, ok := boundedQueryInt(w, r, "timeout_ms", 5000, 100, 30_000)
	if !ok {
		return
	}
	maxEvents, ok := boundedQueryInt(w, r, "max_events", 50, 1, 200)
	if !ok {
		return
	}
	bus := s.deps.Hub.EventBus()
	if bus == nil {
		// Nothing to wait on: what the ring holds, at once.
		events, ok := s.redactedEvents(w, r, id, s.deps.Hub.GetRecentEvents(r.Context(), id, maxEvents))
		if ok {
			writeJSON(w, http.StatusOK, watchedEvents(events, 0, false))
		}
		return
	}
	source, ok := s.openEvents(w, r, bus, id, pattern)
	if !ok {
		return
	}
	defer source.Close()
	ctx, cancel := context.WithTimeout(r.Context(), time.Duration(timeoutMS)*time.Millisecond)
	defer cancel()
	collected, timedOut, err := source.collect(ctx, maxEvents)
	if err != nil {
		s.withholdEvents(w, id, err)
		return
	}
	// The cutoff was checked when the poll started; a revoke during the wait
	// must not still get one batch of events out.
	if s.deps.Authz.ShareViewerRevoked(principalOf(r), id) {
		detailError(w, http.StatusForbidden, "insufficient privileges")
		return
	}
	writeJSON(w, http.StatusOK, watchedEvents(collected, source.Dropped(), timedOut))
}

func watchedEvents(events []map[string]any, dropped int, timedOut bool) map[string]any {
	return map[string]any{"events": events, "dropped_count": dropped, "timed_out": timedOut}
}

// collect waits for up to maxEvents events the reader may see, until ctx ends
// (timedOut) or the worker disconnects.
func (e *eventSource) collect(ctx context.Context, maxEvents int) (events []map[string]any, timedOut bool, err error) {
	events = []map[string]any{}
	for len(events) < maxEvents {
		select {
		case <-ctx.Done():
			return events, true, nil
		case <-e.Ready():
			event := e.Take()
			if event == nil { // worker disconnected
				return events, false, nil
			}
			shown, err := e.show(ctx, event)
			if err != nil {
				return nil, false, err
			}
			if shown != nil {
				events = append(events, shown)
			}
		}
	}
	return events, false, nil
}
