//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package withdrawal

import (
	"log/slog"
	"slices"
	"sync"
	"time"

	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/internal/diagnostics"
)

// Visits is everything that is open.
type Visits struct {
	Judge  *Judge
	Logger *slog.Logger

	mu   sync.Mutex
	open map[string][]*Visit // by session, in the order in which they came
}

// Open is somebody at a door of the session. From here on no change goes past them, until
// the visit is closed.
func (vs *Visits) Open(sessionID, door string) *Visit {
	visit := &Visit{SessionID: sessionID, Door: door}
	vs.mu.Lock()
	if vs.open == nil {
		vs.open = map[string][]*Visit{}
	}
	vs.open[sessionID] = append(vs.open[sessionID], visit)
	vs.mu.Unlock()
	visit.WhenOver(func() { vs.forget(visit) })
	return visit
}

func (vs *Visits) forget(visit *Visit) {
	vs.mu.Lock()
	defer vs.mu.Unlock()
	left := slices.DeleteFunc(vs.open[visit.SessionID], func(one *Visit) bool { return one == visit })
	if vs.open[visit.SessionID] = left; len(left) == 0 {
		delete(vs.open, visit.SessionID)
	}
}

// Of is what is open of a session.
func (vs *Visits) Of(sessionID string) []*Visit {
	vs.mu.Lock()
	defer vs.mu.Unlock()
	return slices.Clone(vs.open[sessionID])
}

// All is what is open of every session.
func (vs *Visits) All() []*Visit {
	vs.mu.Lock()
	defer vs.mu.Unlock()
	var all []*Visit
	for _, visits := range vs.open {
		all = append(all, visits...)
	}
	return all
}

// Settle has a visit that was let in watched from now on. Nothing that changed while it
// was decided is lost, or after that: it was judged by it once this returns, before
// anything goes out to them.
func (vs *Visits) Settle(visit *Visit) {
	visit.settling.Lock()
	defer visit.settling.Unlock()
	held := visit.Held()
	if held == nil || visit.End() != nil {
		return
	}
	changed := visit.takeChange()
	if visit.watched && !changed {
		return
	}
	started := vs.Judge.Clock()
	if changed || vs.Judge.lost(visit, held) || vs.Judge.cutOff(visit, held) {
		vs.look(visit, started)
	} else {
		visit.next = vs.next(visit, RecheckEvery, started)
	}
	if !visit.watched && visit.End() == nil {
		visit.watched = true
		go vs.watch(visit)
	}
}

// -- what changes -------------------------------------------------------------------

// SessionChanged says that the session, or the links to it, are not what they were.
func (vs *Visits) SessionChanged(sessionID string) {
	for _, visit := range vs.Of(sessionID) {
		visit.Change()
	}
}

// SessionCreated ends what is open of another session, that had this id before.
func (vs *Visits) SessionCreated(sessionID string) {
	for _, visit := range vs.Of(sessionID) {
		visit.Finish(AccessChanged)
	}
}

// RightWithdrawn says that something is good no more that may have opened anything, such
// as an API key.
func (vs *Visits) RightWithdrawn() {
	for _, visit := range vs.All() {
		if held := visit.Held(); held != nil && vs.Judge.lost(visit, held) {
			visit.Change()
		}
	}
}

// ViewersRevoked ends what viewers have open whose tokens were just revoked, and is how
// many that were.
func (vs *Visits) ViewersRevoked(sessionID string) int {
	ended := 0
	for _, visit := range vs.Of(sessionID) {
		if held := visit.Held(); held != nil && vs.Judge.cutOff(visit, held) && visit.Finish(LinkEnded) {
			ended++
		}
	}
	return ended
}

// -- judging ------------------------------------------------------------------------

// next is when visit is judged again: after pause, or once a link, a key or a sign-in of
// it expires.
func (vs *Visits) next(visit *Visit, pause time.Duration, started float64) time.Time {
	goodFor := vs.Judge.goodForS(visit, visit.Held(), started)
	if goodFor == 0 {
		return time.Now()
	}
	if goodFor < pause.Seconds() {
		// Rounded up: it has to have expired by then.
		pause = time.Duration(goodFor*float64(time.Second)) + time.Nanosecond
	}
	return time.Now().Add(pause)
}

// watch judges visit again whenever it is time, until it is ended or over.
func (vs *Visits) watch(visit *Visit) {
	ended, over := visit.Ended(), visit.Over()
	for {
		visit.settling.Lock()
		if changed := visit.takeChange(); changed || !time.Now().Before(visit.next) {
			vs.look(visit, vs.Judge.Clock())
		}
		pause := time.NewTimer(time.Until(visit.next))
		visit.settling.Unlock()
		select {
		case <-visit.woken:
		case <-pause.C:
		case <-ended:
		case <-over:
		}
		pause.Stop()
		if visit.End() != nil || isClosed(over) {
			return
		}
		if visit.Gone != nil && visit.Gone() {
			visit.Close()
			return
		}
	}
}

func isClosed(over <-chan struct{}) bool {
	select {
	case <-over:
		return true
	default:
		return false
	}
}

// look judges visit, and ends it if that is the verdict. The caller holds its settling.
func (vs *Visits) look(visit *Visit, started float64) {
	pause := RecheckEvery
	end, err := vs.Judge.Judge(visit)
	if err != nil {
		// A deadline already passed at the start of a retry must not cancel backoff.
		started = vs.Judge.Clock()
		again, ok := visit.patience.Pause(time.Now())
		diagnostics.Protect(vs.Logger).Warn("withdrawal_no_answer", "session_id", visit.SessionID, "door", visit.Door,
			"error", err.Error(), "again_in_s", again.Seconds())
		if ok {
			pause = again
		} else {
			visit.Finish(Unanswered)
		}
	} else {
		visit.patience.Answered()
		if end != nil && visit.Finish(*end) {
			diagnostics.Protect(vs.Logger).Info("withdrawal_ended", "session_id", visit.SessionID, "door", visit.Door, "code", end.Code)
		}
	}
	visit.next = vs.next(visit, pause, started)
}
