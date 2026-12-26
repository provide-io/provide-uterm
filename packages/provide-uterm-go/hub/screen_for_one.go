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
	"time"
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
	_, err := h.SendWorker(ctx, workerID, h.screenQuestion())
	return err
}

func (h *TermHub) screenQuestion() map[string]any {
	return map[string]any{
		"type":   "snapshot_req",
		"req_id": screenQuestionPrefix + h.newID(),
		"ts":     h.clock.Wall(),
	}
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
	st.stopScreenTimer()
	st.ScreenAskedAt = &now
	if h.joinScreenTimeout != "keep" {
		st.screenTimer = time.AfterFunc(screenQuestionLostS*time.Second, func() { h.screenTimeout(workerID, &now) })
	}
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
func (st *WorkerTermState) forgetWhoWaits() {
	st.stopScreenTimer()
	st.AwaitingScreen, st.ScreenAskedAt = nil, nil
}

func (st *WorkerTermState) stopScreenTimer() {
	if st.screenTimer != nil {
		st.screenTimer.Stop()
		st.screenTimer = nil
	}
}

func (st *WorkerTermState) removeBrowser(ws BrowserConn) {
	delete(st.Browsers, ws)
	delete(st.AwaitingScreen, ws)
	if len(st.AwaitingScreen) == 0 && st.screenTimer != nil {
		st.forgetWhoWaits()
	}
}

// screenTimeout runs once per outstanding question. The pointer identifies the
// exact question even if another worker registers at the same clock reading.
func (h *TermHub) screenTimeout(id string, asked *float64) {
	h.lock.Lock()
	st := h.registry.Get(id)
	if st == nil || st.ScreenAskedAt != asked || st.screenTimer == nil {
		h.lock.Unlock()
		return
	}
	st.screenTimer = nil
	worker := st.WorkerWS
	if h.joinScreenTimeout == "retry" {
		now := h.clock.Monotonic()
		st.ScreenAskedAt = &now
		h.lock.Unlock()
		// Address the original socket even if a replacement arrives during the send.
		_ = h.Router.deliverWorker(context.Background(), worker, false, h.screenQuestion())
		return
	}
	waiting := maps.Clone(st.AwaitingScreen)
	h.lock.Unlock()
	warning := map[string]any{"type": "error", "message": "The worker has not sent its current screen."}
	_ = h.Router.broadcast(context.Background(), id, warning, func(ws BrowserConn) bool { return waiting[ws] })
}
