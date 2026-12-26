//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package server

// What is open with a right, and ends with it. The rules are in the package withdrawal.
// Here is what stays open: the browsers' terminals, the consoles and the tunnels' agents,
// which are sockets, and the requests that are answered bit by bit, or only once something
// happens. For leases see lease_end.go. Port of app/open_doors.py.
//
// Whatever is at a door whose right has ended sees that at once, and does what it does
// when the other end goes away, the release of a lease included; nothing more goes out;
// and only then is the other end told why.

import (
	"context"
	"encoding/json"
	"errors"
	"net/http"
	"strings"

	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/withdrawal"
)

// errRightEnded is told to whatever would go on.
var errRightEnded = errors.New("the right to this has ended")

// watchOver has the server judge again whatever is open, from now on.
func (s *Server) watchOver() {
	s.visits = &withdrawal.Visits{Logger: s.logger, Judge: withdrawal.NewJudge(withdrawal.Judge{
		Authz:          s.deps.Authz,
		AdhocObservers: s.cfg.Auth.AllowAdhocBrowserObservers,
		Definition:     s.definition,
		Tokens:         s.deps.TunnelStore.GetToken,
		APIKeys:        s.deps.APIKeys,
		Clock:          s.clock.Wall,
	})}
	s.deps.Hub.Registry.OnSessionCreated = s.visits.SessionCreated
	s.deps.Hub.Registry.OnSessionChanged = s.visits.SessionChanged
}

// atReaderDoor watches over the answers of next, a route whose session is param of its
// path. A route says with letReaderIn that they may.
func (s *Server) atReaderDoor(param string, next http.HandlerFunc) http.HandlerFunc {
	return func(w http.ResponseWriter, r *http.Request) {
		visit := s.visits.Open(r.PathValue(param), withdrawal.Reader)
		defer visit.Close()
		ctx, cancel := untilEnded(context.WithValue(r.Context(), ctxKeyVisit, visit), visit)
		defer cancel()
		answer := &doorAnswer{ResponseWriter: w, visits: s.visits, visit: visit}
		next(answer, r.WithContext(ctx))
		answer.finish()
	}
}

// untilEnded is a ctx that is cancelled with the right to visit.
func untilEnded(ctx context.Context, visit *withdrawal.Visit) (context.Context, context.CancelFunc) {
	ctx, cancel := context.WithCancel(ctx)
	go func() {
		select {
		case <-visit.Ended():
			cancel()
		case <-ctx.Done():
		}
	}()
	return ctx, cancel
}

// letReaderIn says that the caller of r may read the session of that id, as was just
// decided. It is judged again until r is answered, if it is at a door.
func (s *Server) letReaderIn(r *http.Request, id string) {
	visit, at := r.Context().Value(ctxKeyVisit).(*withdrawal.Visit)
	if !at {
		return
	}
	p := principalOf(r)
	session, known := s.definition(id)
	visit.LetIn(withdrawal.Held{Principal: p, Among: known && s.deps.Authz.Reaches(p, session)})
	s.visits.Settle(visit)
}

// How far an answer is. Nothing has gone out yet; or it is an event stream, which can end
// at any time; or it goes out, all of it.
const (
	answerAhead = iota
	answerStreams
	answerPasses
)

// doorAnswer is what a route answers at a door. It goes out unless the right to it has
// ended by then.
type doorAnswer struct {
	http.ResponseWriter
	visits *withdrawal.Visits
	visit  *withdrawal.Visit
	state  int
}

// withheld reports whether nothing of what the route says goes out.
func (a *doorAnswer) withheld() bool { return a.state != answerPasses && a.visit.End() != nil }

func (a *doorAnswer) WriteHeader(status int) {
	if status < http.StatusBadRequest {
		a.visits.Settle(a.visit)
	}
	if a.withheld() {
		return
	}
	a.state = answerPasses
	if strings.HasPrefix(a.Header().Get("Content-Type"), "text/event-stream") && status < http.StatusBadRequest {
		a.state = answerStreams
	}
	a.ResponseWriter.WriteHeader(status)
}

func (a *doorAnswer) Write(body []byte) (int, error) {
	if a.withheld() {
		return 0, errRightEnded
	}
	return a.ResponseWriter.Write(body)
}

// Flush sends what was written so far.
func (a *doorAnswer) Flush() {
	if flusher, can := a.ResponseWriter.(http.Flusher); can && !a.withheld() {
		flusher.Flush()
	}
}

// finish says why it has ended, if the route has not said everything before.
func (a *doorAnswer) finish() {
	switch {
	case !a.withheld():
	case a.state == answerAhead:
		end := a.visit.End()
		detailError(a.ResponseWriter, end.Status, end.Detail)
	default:
		said, _ := json.Marshal(a.visit.End().Event()) // texts always encode
		flusher, can := a.ResponseWriter.(http.Flusher)
		sseWrite(a.ResponseWriter, flusher, can, said)
	}
}
