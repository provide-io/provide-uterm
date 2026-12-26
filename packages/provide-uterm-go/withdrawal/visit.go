//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package withdrawal

import (
	"sync"
	"time"

	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/serverauth"
)

// The doors that somebody comes through. Whatever else is open drives the session.
const (
	Terminal = "terminal"
	Console  = "console"
	Reader   = "reader"
	Lease    = "lease"
	// Agent is the door of the program that runs a tunnel. It has the tunnel's own token
	// and no other right to it, whoever a proxy says that it is.
	Agent = "agent"
)

// Held is with what somebody has something open, and as what they were let in. What they
// came with is not kept: it is looked up what became of it.
type Held struct {
	Principal *serverauth.Principal
	// Role is as what they have a terminal, and Adhoc whether that is of a session
	// without a definition.
	Role  string
	Adhoc bool
	// Among is whether they are told of the people in the session, as nobody is who only
	// watches a public one.
	Among bool
	// TokenHash is what the token of a tunnel's agent hashes to.
	TokenHash string
	// LeaseID is the lease that is held.
	LeaseID string
}

// Visit is one thing that is open. The zero value is.
type Visit struct {
	SessionID, Door string
	// Gone is whether nothing is open any more, for what nobody closes; nil for never.
	// It is set before the visit is settled.
	Gone func() bool

	mu       sync.Mutex
	held     *Held
	end      *End
	ended    chan struct{}
	over     chan struct{}
	isOver   bool
	whenOver []func()
	// changed is whether something has that it was not judged by, and woken what tells
	// whoever watches it.
	changed bool
	woken   chan struct{}

	// settling is held while it is judged, and guards what is below.
	settling sync.Mutex
	patience Patience
	watched  bool
	next     time.Time // when it is judged again
}

// ready makes the channels. The caller holds the lock.
func (v *Visit) ready() {
	if v.ended == nil {
		v.ended, v.over, v.woken = make(chan struct{}), make(chan struct{}), make(chan struct{}, 1)
	}
}

// LetIn says that it was decided that they may, as held says. Said again, it replaces what
// it is held with.
func (v *Visit) LetIn(held Held) {
	v.mu.Lock()
	defer v.mu.Unlock()
	v.held = &held
}

// Held is with what it is open, nil before that is decided.
func (v *Visit) Held() *Held {
	v.mu.Lock()
	defer v.mu.Unlock()
	return v.held
}

// Change says that something has changed that it was not judged by.
func (v *Visit) Change() {
	v.mu.Lock()
	defer v.mu.Unlock()
	v.ready()
	v.changed = true
	select {
	case v.woken <- struct{}{}:
	default: // it was told, and has not looked yet
	}
}

// takeChange reports whether something has changed. From now on it is judged by that.
func (v *Visit) takeChange() bool {
	v.mu.Lock()
	defer v.mu.Unlock()
	changed := v.changed
	v.changed = false
	return changed
}

// Finish ends it now. False if it was ended before, which is how it stays.
func (v *Visit) Finish(end End) bool {
	v.mu.Lock()
	defer v.mu.Unlock()
	if v.end != nil {
		return false
	}
	v.ready()
	v.end = &end
	close(v.ended)
	return true
}

// Ended is closed once it is ended.
func (v *Visit) Ended() <-chan struct{} {
	v.mu.Lock()
	defer v.mu.Unlock()
	v.ready()
	return v.ended
}

// End is how it was ended, nil if it was not.
func (v *Visit) End() *End {
	v.mu.Lock()
	defer v.mu.Unlock()
	return v.end
}

// Over is closed once the visit is over, however it ended.
func (v *Visit) Over() <-chan struct{} {
	v.mu.Lock()
	defer v.mu.Unlock()
	v.ready()
	return v.over
}

// WhenOver has told called once when the visit is over, however it ended; now if it is.
func (v *Visit) WhenOver(told func()) {
	v.mu.Lock()
	over := v.isOver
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
	v.ready()
	told := v.whenOver
	if !v.isOver {
		close(v.over)
	}
	v.isOver, v.whenOver = true, nil
	v.mu.Unlock()
	for _, one := range told {
		one()
	}
}
