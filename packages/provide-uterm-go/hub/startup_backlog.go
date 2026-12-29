//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package hub

// What a session says while a browser of it is still being greeted. Port of
// server/bridge/hub/startup_backlog.py.
//
// The hello, the state of the hijack, who is there and the last screen come first,
// and each is as of the browser's registration. So whatever is broadcast after that is
// in none of them, and is held for the browser until it has them: output in its order,
// up to the screen that stands for it. (docs/decisions/ard-startup-broadcast-window.md)
//
// Two are not held as they are. Of the states of a hijack only that there was one,
// because its owner is "me" for one browser and "other" for the rest, so it is made
// when it is delivered. And a presence_update not at all: it says where a cursor is,
// and the next one says it again.
//
// What is held has the bound of the browser's outbox, and past it the same happens:
// output gives way to the last screen, and a browser for which too much is left even
// so is closed.

import (
	"context"
	"unicode/utf8"

	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/deckmux"
)

const (
	hijackStateFrameType = "hijack_state"
	snapshotFrameType    = "snapshot"
)

// startupBacklog is what one browser is told once it is greeted.
type startupBacklog struct {
	waiting Waiting[map[string]any]
	// tooMuch is whether more was said than may wait, and none of it output.
	tooMuch bool
}

// hold holds frame, which is chars long as it is sent.
func (b *startupBacklog) hold(frame map[string]any, chars int) {
	kind := str(frame["type"])
	switch kind {
	case snapshotFrameType:
		b.waiting.Forget(func(held Held[map[string]any]) bool { return held.Output })
	case hijackStateFrameType:
		b.waiting.Forget(func(held Held[map[string]any]) bool { return str(held.Frame["type"]) == hijackStateFrameType })
	}
	if !b.waiting.Keep(frame, chars, kind == "term" || kind == snapshotFrameType) {
		b.tooMuch = true
	}
}

// holdForStarting holds msg for ws if that is still being greeted, and reports whether
// it is. text is msg as it is sent. The caller holds the lock.
func (h *TermHub) holdForStarting(ws BrowserConn, msg map[string]any, text string) bool {
	if !h.startupPendingBrowsers[ws] {
		return false
	}
	if str(msg["type"]) != deckmux.MsgPresenceUpdate {
		backlog := h.startupPendingFrames[ws]
		if backlog == nil {
			backlog = &startupBacklog{}
			h.startupPendingFrames[ws] = backlog
		}
		backlog.hold(msg, utf8.RuneCountInString(text))
	}
	return true
}

// ActivateBrowserBroadcasts tells ws what was held for it, and lets it hear the
// broadcasts from there on. It stays pending until nothing is held any more, so that a
// frame that is broadcast meanwhile takes its place behind the others.
//
// An error ends the connection: the output policy cannot be asked, or too much is held,
// for which the browser has been closed with [CloseTooSlow] and [ErrTooSlow] is
// returned. A browser that takes no more is no error here; its own disconnect deals
// with it.
func (c *ConnectionManager) ActivateBrowserBroadcasts(ctx context.Context, workerID string, ws BrowserConn) error {
	hub := c.hub
	for {
		backlog := c.takeBacklog(workerID, ws)
		if backlog == nil {
			return nil
		}
		if backlog.tooMuch {
			hub.logger.Warn("startup_backlog_too_long", "worker_id", workerID)
			if closer, ok := ws.(BrowserCloser); ok {
				_ = closer.Close(ctx, CloseTooSlow, CloseTooSlowReason)
			}
			return ErrTooSlow
		}
		var held []map[string]any
		if backlog.waiting.Missed {
			// Without a recipient it is as it was kept, and redacted with the rest.
			if screen, _ := hub.GetLastSnapshot(ctx, workerID, nil); screen != nil {
				screen = copyMap(screen)
				screen["type"] = snapshotFrameType
				held = append(held, screen)
			}
		}
		for _, one := range backlog.waiting.Frames {
			held = append(held, one.Frame)
		}
		if there, err := c.tell(ctx, workerID, ws, held); err != nil || !there {
			return err
		}
		if backlog.waiting.Missed {
			_ = hub.RequestScreenFor(ctx, workerID, ws)
		}
	}
}

// takeBacklog takes what is held for ws. If that is nothing, ws hears the broadcasts
// from now on.
func (c *ConnectionManager) takeBacklog(workerID string, ws BrowserConn) *startupBacklog {
	hub := c.hub
	hub.lock.Lock()
	defer hub.lock.Unlock()
	backlog := hub.startupPendingFrames[ws]
	delete(hub.startupPendingFrames, ws)
	if backlog == nil {
		if st := hub.registry.Get(workerID); st != nil {
			// One that disconnected meanwhile is left pending on purpose.
			if _, there := st.Browsers[ws]; there {
				delete(hub.startupPendingBrowsers, ws)
			}
		}
	}
	return backlog
}

// tell sends held as ws may see it now, and reports false if ws takes it no more.
func (c *ConnectionManager) tell(ctx context.Context, workerID string, ws BrowserConn, held []map[string]any) (there bool, err error) {
	hub := c.hub
	redactor, err := hub.outputRedactorFor(ctx, workerID, ws, held)
	if err != nil {
		return false, err
	}
	for _, frame := range held {
		if str(frame["type"]) == hijackStateFrameType {
			if frame, err = frameToMap(hub.HijackStateMsgFor(ctx, workerID, ws)); err != nil {
				return false, err
			}
		} else if redactor != nil {
			frame = redactFrameFields(frame, redactor)
		}
		payload, err := encodeBrowserFrame(frame)
		if err != nil {
			return false, err
		}
		if err := sendToBrowser(ctx, ws, payload); err != nil {
			// It is gone. It stays pending, so that no broadcast is sent to it; the
			// disconnect clears both.
			hub.logger.Warn("startup_frame_flush_failed", "worker_id", workerID, "error", err)
			hub.lock.Lock()
			delete(hub.startupPendingFrames, ws)
			hub.lock.Unlock()
			return false, nil
		}
	}
	return true, nil
}

// outputRedactorFor redacts by the output policy as it is for ws now, or is nil if
// there is nothing to redact among held.
func (h *TermHub) outputRedactorFor(
	ctx context.Context, workerID string, ws BrowserConn, held []map[string]any,
) (*StreamRedactor, error) {
	covered := false
	for _, frame := range held {
		covered = covered || contentEventTypes[str(frame["type"])]
	}
	if h.outputPolicyGate == nil || !covered {
		return nil, nil
	}
	pc, err := h.preparePolicyContext(ctx, ws, workerID, strp("output"))
	if err != nil {
		return nil, err
	}
	rules, err := h.outputPolicyGate.GetRedactionRules(ctx, pc)
	if err != nil || len(rules) == 0 {
		return nil, err
	}
	return NewStreamRedactor(rules), nil
}
