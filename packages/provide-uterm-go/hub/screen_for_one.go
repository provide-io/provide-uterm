// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
package hub

// The present screen of a session for one who has just come, and for nobody else. Port of
// server/bridge/hub/screen_for_one.py.
//
// What the hub has stored is the last snapshot that the worker sent, and a worker that
// sends its output only may not have sent one for hours. So the hub asks the worker
// itself, for whoever joins and for whoever fell behind.
//
// The answer goes to those who wait for one. Nobody else may notice, least of all the
// holder of a hijack, who may be waiting for a certain screen: it is not stored, is no
// event of the session, and is told by the id of its question. A worker that does not
// send the id back is not refused: its answer is a snapshot like any other, for
// everybody.
//
// Many who join at once lead to one question. The worker's answer comes after the join in
// its stream, so it is new enough for whoever joined while the question was out.

import (
	"context"
	"maps"
	"strings"
)

const (
	// screenQuestionPrefix is what the id of a question for somebody begins with. The
	// answer, which has the same id, is for them alone.
	screenQuestionPrefix = "join:"
	// screenQuestionLostS is after how many seconds such a question counts as lost, and
	// the next who joins asks again.
	screenQuestionLostS = 5.0
)

// IsForThoseWhoWait reports whether a snapshot with this id answers a question that was
// asked for somebody.
func IsForThoseWhoWait(reqID any) bool {
	return strings.HasPrefix(str(reqID), screenQuestionPrefix)
}

// RequestScreenFor has the worker's present screen shown to ws, a browser of the session.
func (h *TermHub) RequestScreenFor(ctx context.Context, workerID string, ws BrowserConn) error {
	if !h.waitForScreen(workerID, ws) {
		return nil
	}
	_, err := h.SendWorker(ctx, workerID, map[string]any{
		"type":   "snapshot_req",
		"req_id": screenQuestionPrefix + h.newID(),
		"ts":     h.clock.Wall(),
	})
	return err
}

// waitForScreen notes that ws waits, and reports whether the worker is to be asked.
func (h *TermHub) waitForScreen(workerID string, ws BrowserConn) bool {
	h.lock.Lock()
	defer h.lock.Unlock()
	st := h.registry.Get(workerID)
	// The agent of a tunnel has no answer to give.
	if st == nil || st.WorkerWS == nil || st.IsTunnelWorker {
		return false
	}
	if _, here := st.Browsers[ws]; !here {
		return false
	}
	// Whoever left meanwhile is forgotten here, for a worker may never answer.
	maps.DeleteFunc(st.AwaitingScreen, func(waiting BrowserConn, _ bool) bool {
		_, here := st.Browsers[waiting]
		return !here
	})
	if st.AwaitingScreen == nil {
		st.AwaitingScreen = map[BrowserConn]bool{}
	}
	st.AwaitingScreen[ws] = true
	now := h.clock.Monotonic()
	if st.ScreenAskedAt != nil && now-*st.ScreenAskedAt < screenQuestionLostS {
		return false
	}
	st.ScreenAskedAt = &now
	return true
}

// ShowThoseWhoWait shows screen, which worker answered with, to those who wait for one.
func (h *TermHub) ShowThoseWhoWait(ctx context.Context, workerID string, worker WorkerWS, screen map[string]any) error {
	h.lock.Lock()
	st := h.registry.Get(workerID)
	if st == nil || st.WorkerWS != worker {
		h.lock.Unlock()
		return nil
	}
	waiting := st.AwaitingScreen
	st.forgetWhoWaits()
	h.lock.Unlock()
	return h.Router.broadcast(ctx, workerID, screen, func(ws BrowserConn) bool { return waiting[ws] })
}

// forgetWhoWaits is for when there is no question out any more. The caller holds the lock.
func (st *WorkerTermState) forgetWhoWaits() { st.AwaitingScreen, st.ScreenAskedAt = nil, nil }
