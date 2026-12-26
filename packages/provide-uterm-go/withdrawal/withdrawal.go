//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

// Package withdrawal is what is open with a right, and ends with it. Port of
// provide.uterm.server.withdrawal and withdrawal_judge.
//
// A terminal, a console, an event stream, a request that waits, a lease and the agent of
// a tunnel were each let in once. Every one of them is a [Visit], and [Visits] has it
// judged again when something about its session, its link or its key changes, when a
// sign-in runs out, and every [RecheckEvery] for what changes elsewhere: in a policy
// engine, or by the clock. Whoever has less left than they were let in with is ended, and
// comes back with what they may.
//
// A judge that gets no answer has not heard a no. It is asked again after longer and
// longer pauses, and only when there was no answer at all for [GiveUpAfter] does what it
// should have judged end ([Patience]).
//
// Nothing here knows how a visit is ended: that is for whoever opened it.
package withdrawal

import (
	"net/http"
	"time"
)

const (
	// RecheckEvery is how long whatever is open goes without being judged again.
	RecheckEvery = 60 * time.Second
	// GiveUpAfter is how long a judge may give no answer at all, and FirstRetry how soon
	// it is asked again at first.
	GiveUpAfter = 300 * time.Second
	FirstRetry  = time.Second

	// LinkEndedCloseCode closes a socket whose link or token is good no more. 4410 echoes
	// HTTP 410: the grant exists no longer, and nothing is gained by connecting again.
	LinkEndedCloseCode = 4410
	// ChangedCloseCode closes a socket whose person may less than they did. 4403 echoes
	// HTTP 403; to connect again gives them what is left.
	ChangedCloseCode = 4403
	// SignedOutCloseCode closes a socket whose sign-in has run out. 4401 echoes HTTP 401:
	// come back, and sign in anew.
	SignedOutCloseCode = 4401
)

// End is how a visit ends: the close of a socket, or the refusal of a request.
type End struct {
	Code   int
	Reason string
	Status int
	Detail string
}

// Changed is the end of a visit for that reason; whoever comes back gets what they may.
func Changed(reason string) End {
	return End{ChangedCloseCode, reason, http.StatusForbidden, "insufficient privileges"}
}

var (
	// LinkEnded is generic on purpose: whoever embeds this knows why and can say so.
	LinkEnded = End{LinkEndedCloseCode, "viewer access revoked", http.StatusForbidden, "insufficient privileges"}
	// AccessChanged is for whoever has less left than what this was opened for.
	AccessChanged = Changed("your access to this session has changed")
	// Unanswered is for whoever could not be judged for too long.
	Unanswered = Changed("your access to this session cannot be checked")
	// TunnelEnded is for the agent of a tunnel whose token was taken back.
	TunnelEnded = End{LinkEndedCloseCode, "the token of this tunnel is no longer valid", http.StatusForbidden, "insufficient privileges"}
	// SignedOut is for whoever's sign-in has run out.
	SignedOut = End{SignedOutCloseCode, "your sign-in has ended", http.StatusUnauthorized, "authentication required"}
)

// Event is the last one of an event stream.
type Event struct {
	Type   string `json:"type"`
	Reason string `json:"reason"`
}

// Event is what an event stream that ends so says last.
func (e End) Event() Event {
	kind := map[int]string{
		LinkEndedCloseCode: "viewer_access_revoked",
		ChangedCloseCode:   "access_changed",
		SignedOutCloseCode: "sign_in_ended",
	}[e.Code]
	return Event{Type: kind, Reason: e.Reason}
}

// Patience is how long to go on without an answer. The zero value has had one just now.
type Patience struct {
	silentSince time.Time
	next        time.Duration
}

// Answered says that there was one, and all is forgotten.
func (p *Patience) Answered() { *p = Patience{} }

// Pause is how long to wait before asking again, after no answer at now; ok is false
// once it is enough.
func (p *Patience) Pause(now time.Time) (pause time.Duration, ok bool) {
	if p.silentSince.IsZero() {
		p.silentSince, p.next = now, FirstRetry
	}
	left := p.silentSince.Add(GiveUpAfter).Sub(now)
	if left <= 0 {
		return 0, false
	}
	pause = min(p.next, left)
	p.next = min(2*p.next, RecheckEvery)
	return pause, true
}
