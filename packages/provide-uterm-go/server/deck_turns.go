//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package server

import (
	"context"
	"math"
	"slices"
	"sync"
	"time"

	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/deckmux"
	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/serverconfig"
)

// DeckMux control is advisory. A replay travels back to the exact tab that
// typed it. The browser must submit input through normal authorization.
type deckTurns struct {
	sync.Mutex
	sessions map[string]*turnSession
}

type turnSession struct {
	users      map[*browserConn]string
	line       []*browserConn
	store      *deckmux.PresenceStore
	transfer   *deckmux.TransferManager
	idle       float64
	generation uint64
	revision   uint64
	since      float64
}

type deckNotice struct {
	to       *browserConn
	frame    map[string]any
	revision uint64
}

func (s *Server) joinDeck(id string, bc *browserConn, user string, def *serverconfig.SessionDefinition) {
	d := &s.turns
	d.Lock()
	defer d.Unlock()
	if d.sessions == nil {
		d.sessions = map[string]*turnSession{}
	}
	r := d.sessions[id]
	if r == nil {
		generation, _ := s.deps.Hub.DeckAccess(id, bc)
		r = &turnSession{users: map[*browserConn]string{}, store: s.deck().GetPresenceStore(id), generation: generation,
			idle: float64(def.AutoTransferIdleS), transfer: deckmux.NewTransferManager(float64(def.AutoTransferIdleS), def.KeystrokeQueue)}
		d.sessions[id] = r
	}
	r.users[bc] = user
}

func (r *turnSession) forget(bc *browserConn) {
	r.transfer.ClearQueue(bc.DeckMuxAnonID())
	r.line = slices.DeleteFunc(r.line, func(waiting *browserConn) bool { return waiting == bc })
}

func (s *Server) leaveDeck(id string, bc *browserConn) {
	d := &s.turns
	d.Lock()
	defer d.Unlock()
	if r := d.sessions[id]; r != nil {
		r.forget(bc)
		delete(r.users, bc)
		if len(r.users) == 0 {
			delete(d.sessions, id)
		}
	}
}

func (s *Server) deckTurn(id string, bc *browserConn, msg map[string]any) {
	d := &s.turns
	d.Lock()
	r := d.sessions[id]
	if r == nil {
		d.Unlock()
		return
	}
	generation, eligible := s.deps.Hub.DeckAccess(id, bc)
	if generation != r.generation {
		for len(r.line) > 0 {
			r.forget(r.line[0])
		}
		r.store.ClearOwner()
		r.generation = generation
		r.revision++
	}
	notices := r.advance(s, id, bc, msg, eligible)
	d.Unlock()
	for _, notice := range notices {
		if !s.maySendDeck(id, r, notice) {
			continue
		}
		if payload, err := encodeControlMap(notice.frame); err == nil {
			ctx, cancel := context.WithTimeout(context.Background(), 2*time.Second)
			_ = notice.to.SendText(ctx, payload)
			cancel()
		}
	}
}

func (r *turnSession) reset(now float64) {
	r.since = now
	r.transfer.ResetWarning()
}

func (r *turnSession) handover(now float64, from string, to *browserConn, reason string) []deckNotice {
	r.revision++
	user := r.users[to]
	var queued string
	if to == nil {
		r.store.ClearOwner()
	} else {
		r.store.SetOwner(user)
		token := to.DeckMuxAnonID()
		if r.transfer.QueueMode() == deckmux.QueueModeReplay {
			queued = r.transfer.FlushQueue(token)
		} else {
			queued = r.transfer.GetQueueDisplay(token)
		}
		for tab, member := range r.users {
			if member == user {
				r.forget(tab)
			}
		}
	}
	r.reset(now)
	var notices []deckNotice
	for ws := range r.users {
		if ws != to {
			notices = append(notices, deckNotice{ws, deckmux.MakeControlTransfer(from, user, reason, ""), r.revision})
		}
	}
	if to != nil {
		notices = append(notices, deckNotice{to, deckmux.MakeControlTransfer(from, user, reason, queued), r.revision})
	}
	return notices
}

func (r *turnSession) advance(s *Server, id string, bc *browserConn, msg map[string]any, eligible bool) []deckNotice {
	now := s.clock.Monotonic()
	owner, held := r.store.GetOwner()
	if bc != nil {
		user, here := r.users[bc]
		if !here || !eligible || bc.onlyWatches || bc.hasEnded() {
			return nil
		}
		switch msg["type"] {
		case "input", deckmux.MsgPresenceUpdate:
			if held && user == owner.UserID && (msg["type"] == "input" || msg["typing"] == true) {
				r.reset(now)
			}
		case deckmux.MsgControlRequest:
			if !held {
				return r.handover(now, "", bc, deckmux.ReasonHandover)
			}
			if owner.UserID == user {
				return r.handover(now, user, nil, deckmux.ReasonHandover)
			}
			r.enqueue(now, bc)
		case deckmux.MsgQueuedInput:
			keys, ok := msg["keys"].(string)
			if !ok || keys == "" || user == owner.UserID {
				return nil
			}
			r.enqueue(now, bc)
			display := r.transfer.QueueKeystroke(bc.DeckMuxAnonID(), keys)
			present, _ := r.store.Get(user)
			frame := present.ToDict()
			frame["type"], frame["queued_keys"] = deckmux.MsgPresenceUpdate, display
			return []deckNotice{{bc, frame, r.revision}}
		}
		return nil
	}
	if !held || !r.transfer.AutoTransferEnabled() {
		return nil
	}
	for len(r.line) > 0 {
		next := r.line[0]
		gen, ok := s.deps.Hub.DeckAccess(id, next)
		if !ok || next.onlyWatches || next.hasEnded() || gen != r.generation || r.users[next] == owner.UserID {
			r.forget(next)
			continue
		}
		idle := now - r.since
		warn, give := r.transfer.CheckAutoTransfer(idle, []string{r.users[next]})
		if give {
			return r.handover(now, owner.UserID, next, deckmux.ReasonAutoIdle)
		}
		var notices []deckNotice
		if warn {
			for ws, user := range r.users {
				if user == owner.UserID {
					notices = append(notices, deckNotice{ws, map[string]any{"type": deckmux.MsgAutoTransferWarning, "from_user_id": user, "to_user_id": r.users[next], "seconds_remaining": math.Ceil(r.idle - idle)}, r.revision})
				}
			}
		}
		return notices
	}
	return nil
}

func (r *turnSession) enqueue(now float64, bc *browserConn) {
	if len(r.line) == 0 {
		r.reset(now)
	}
	if !slices.Contains(r.line, bc) {
		r.line = append(r.line, bc)
	}
}

// Earlier deliveries may have blocked while a browser changed roles, or the
// worker or owner changed. Never hold the turn lock across socket I/O.
func (s *Server) maySendDeck(id string, r *turnSession, n deckNotice) bool {
	if n.to.hasEnded() {
		return false
	}
	d := &s.turns
	d.Lock()
	defer d.Unlock()
	user, member := r.users[n.to]
	if d.sessions[id] != r || !member || r.revision != n.revision {
		return false
	}
	gen, allowed := s.deps.Hub.DeckAccess(id, n.to)
	if gen != r.generation {
		return false
	}
	if keys, _ := n.frame["queued_keys"].(string); keys == "" {
		return true
	}
	if !allowed || n.to.onlyWatches {
		return false
	}
	if n.frame["type"] == deckmux.MsgPresenceUpdate {
		return n.frame["user_id"] == user
	}
	owner, held := r.store.GetOwner()
	return held && owner.UserID == user && n.frame["to_user_id"] == user
}
