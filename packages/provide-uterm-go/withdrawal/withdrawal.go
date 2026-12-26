//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

// Package withdrawal is what is open with a right, and ends with it. Port of
// provide.uterm.server.withdrawal.
package withdrawal

import (
	"net/http"
	"sync"
	"time"
)

const (
	// RecheckEvery is how long whatever is open goes without being judged again.
	RecheckEvery = 60 * time.Second
	// GiveUpAfter is how long a judge may give no answer at all, and FirstRetry how soon
	// it is asked again at first.
	GiveUpAfter = 300 * time.Second
	FirstRetry  = time.Second

	// ChangedCloseCode closes a socket whose person may less than they did.
	ChangedCloseCode = 4403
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

// Visit is one thing that is open. The zero value is.
type Visit struct {
	mu       sync.Mutex
	end      *End
	ended    chan struct{}
	over     bool
	whenOver []func()
}

// Finish ends it now. False if it was ended before, which is how it stays.
func (v *Visit) Finish(end End) bool {
	ended := v.Ended()
	v.mu.Lock()
	defer v.mu.Unlock()
	if v.end != nil {
		return false
	}
	v.end = &end
	close(ended)
	return true
}

// Ended is closed once it is ended.
func (v *Visit) Ended() chan struct{} {
	v.mu.Lock()
	defer v.mu.Unlock()
	if v.ended == nil {
		v.ended = make(chan struct{})
	}
	return v.ended
}

// End is how it was ended, nil if it was not.
func (v *Visit) End() *End {
	v.mu.Lock()
	defer v.mu.Unlock()
	return v.end
}

// WhenOver has told called once when the visit is over, however it ended; now if it is.
func (v *Visit) WhenOver(told func()) {
	v.mu.Lock()
	over := v.over
	if !over {
		v.whenOver = append(v.whenOver, told)
	}
	v.mu.Unlock()
	if over {
		told()
	}
}

// Close says that the visit is over.
func (v *Visit) Close() {
	v.mu.Lock()
	told := v.whenOver
	v.over, v.whenOver = true, nil
	v.mu.Unlock()
	for _, one := range told {
		one()
	}
}
