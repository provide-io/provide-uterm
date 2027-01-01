//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package bridge

import (
	"context"
	"fmt"
	"time"

	"github.com/coder/websocket"

	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/controlchannel"
	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/defaults"
	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/wsalive"
)

// enqueueHello queues the worker_hello handshake frame. Port of the
// worker_hello builder (shell.terminal._output.worker_hello) + protocol range.
func (b *TermBridge) enqueueHello() {
	protocol := map[string]any{
		"min":       MinProtocolVersion,
		"max":       MaxProtocolVersion,
		"preferred": PreferredProtocolVersion,
	}
	b.mu.Lock()
	mode := b.inputMode
	b.mu.Unlock()
	payload := map[string]any{
		"type":       "worker_hello",
		"input_mode": mode,
		"ts":         nowTS(),
		"protocol":   protocol,
	}
	if len(b.capabilities) > 0 {
		payload["capabilities"] = b.capabilities
	}
	b.enqueue(queuedFrame{control: payload})
}

// heartbeatLoop emits an inline heartbeat frame at the configured cadence.
func (b *TermBridge) heartbeatLoop(ctx context.Context, cancel context.CancelFunc) {
	defer cancel()
	ticker := time.NewTicker(b.heartbeatInterval)
	defer ticker.Stop()
	for {
		select {
		case <-ctx.Done():
			return
		case <-ticker.C:
			b.enqueue(queuedFrame{control: map[string]any{"type": "heartbeat", "ts": nowTS()}})
		}
	}
}

// defaultSettleTick is how often settleLoop offers the observer the screen: a
// fifth of the settle period, so a screen is taken within a fifth of a period
// of falling due. The reference checks on every pass of its socket loop, whose
// cadence is its connector's poll interval; here the socket loop is the send
// and receive goroutines, which block, so the check gets a ticker of its own.
var defaultSettleTick = time.Duration(defaults.RecordedScreenSettleS * float64(time.Second) / 5)

// settleLoop offers the observer the session's screen on every tick, for as
// long as the connection is up, so a session nobody reads is still recorded:
// a connector that streams raw output (a PAM capture) only sends term frames,
// and a screen is otherwise sent, and so recorded, only when a viewer asks for
// one. It runs only when the session records its own screen
// (Config.RecordScreens, from recording.screen_interval_s). Whether a screen
// is due -- output has paused, or has gone unrecorded for an interval, and
// the last screen recorded is an interval old -- is the observer's to decide (the reference's
// _record_settled_screen and _note_output live on the runtime that owns the
// recording, which is the observer here); the bridge only owns the snapshot
// source and the clock tick. A failed recording write ends the connection,
// as the exception from _log_snapshot ends the reference's _bridge_session.
// The ticker stops with the connection, like heartbeatLoop's.
func (b *TermBridge) settleLoop(ctx context.Context, cancel context.CancelFunc) {
	defer cancel()
	ticker := time.NewTicker(b.settleTick)
	defer ticker.Stop()
	for {
		select {
		case <-ctx.Done():
			return
		case <-ticker.C:
			if err := b.observer.RecordSettledScreen(b.snapshotFrame); err != nil {
				b.setConnErr(err)
				return
			}
		}
	}
}

// endLoop ends the connection when the worker's session has ended by itself, once
// everything it said was sent, and its last screen after that.
func (b *TermBridge) endLoop(ctx context.Context, ended <-chan struct{}) {
	select {
	case <-ctx.Done():
		return
	case <-ended:
	}
	last := []queuedFrame{{last: true}}
	if frame := b.snapshotFrame(); frame != nil && !b.screensOnRequest {
		last = []queuedFrame{{control: frame}, {last: true}}
	}
	for _, frame := range last {
		select {
		case b.sendQ <- frame:
		case <-ctx.Done():
			return
		}
	}
}

// sendLoop drains the send queue onto the socket. Port of _send_loop.
func (b *TermBridge) sendLoop(ctx context.Context, cancel context.CancelFunc, conn *websocket.Conn) {
	defer cancel()
	for {
		select {
		case <-ctx.Done():
			return
		case f := <-b.sendQ:
			if f.last {
				b.setConnErr(ErrUpstreamEnded)
				_ = conn.Close(websocket.StatusNormalClosure, "")
				return
			}
			payload, err := encodeQueuedFrame(f)
			if err != nil {
				// Serialization failure: skip the bad message rather than
				// tearing down the connection.
				b.logger.Warn("send_loop_serialization_error", "worker_id", b.workerID, "error", err.Error())
				continue
			}
			if err := conn.Write(ctx, websocket.MessageText, []byte(payload)); err != nil {
				b.logger.Warn("send_loop_network_error", "worker_id", b.workerID, "error", err.Error())
				b.setConnErr(err)
				return
			}
			if err := b.observer.FrameSent(payload, observedFrame(f)); err != nil {
				b.setConnErr(err)
				return
			}
		}
	}
}

// encodeQueuedFrame encodes one queued frame. Port of _encode_bridge_frame.
func encodeQueuedFrame(f queuedFrame) (string, error) {
	if f.isTerm {
		return controlchannel.EncodeTerminalData(f.data), nil
	}
	return controlchannel.EncodeControlFrame(f.control)
}

// recvLoop reads and dispatches inbound frames. On exit it self-clears the
// hijack so the worker is never left paused after a drop. Port of _recv_loop.
func (b *TermBridge) recvLoop(ctx context.Context, cancel context.CancelFunc, conn *websocket.Conn) {
	defer cancel()
	// Self-clear hijack with a fresh context so a cancelled connCtx does not
	// skip the resume. Port of the _recv_loop finally block.
	defer b.setHijacked(context.Background(), false)

	decoder := controlchannel.NewDecoder(controlchannel.DecoderOptions{MaxControlPayloadBytes: b.maxWSMessageBytes})
	for {
		msgType, raw, err := wsalive.Read(ctx, conn)
		if err != nil {
			b.logger.Debug("recv_loop_read_error", "worker_id", b.workerID, "error", err.Error())
			if websocket.CloseStatus(err) == WorkerReplacedCloseCode {
				err = ErrReplaced
			}
			b.setConnErr(err)
			return
		}
		var chunk string
		if msgType == websocket.MessageBinary {
			chunk = controlchannel.WSBytesToChannelStr(raw)
		} else {
			chunk = string(raw)
		}
		if err := b.observer.WireReceived(chunk); err != nil {
			b.setConnErr(err)
			return
		}
		events, err := decoder.Feed(chunk)
		if err != nil {
			b.logger.Debug("recv_loop_bad_stream", "worker_id", b.workerID, "error", err.Error())
			// The reference raises RuntimeError(f"invalid control channel: {exc}").
			b.setConnErr(fmt.Errorf("invalid control channel: %w", err))
			return
		}
		for _, event := range events {
			switch e := event.(type) {
			case controlchannel.DataChunk:
				if e.Data != "" {
					if err := b.observer.InputReceived(e.Data); err != nil {
						b.setConnErr(err)
						return
					}
					b.sendKeys(ctx, e.Data)
				}
			case controlchannel.ControlChunk:
				if err := b.observer.ControlReceived(e.Control); err != nil {
					b.setConnErr(err)
					return
				}
				b.dispatchControl(ctx, e.Control)
			}
		}
	}
}

// dispatchControl handles one decoded control message. Port of
// _dispatch_control_msg (plus the resume-token receipt this port adds).
func (b *TermBridge) dispatchControl(ctx context.Context, msg map[string]any) {
	mtype, _ := msg["type"].(string)
	switch mtype {
	case "snapshot_req":
		b.sendScreen(msg["req_id"])
	case "control":
		switch action, _ := msg["action"].(string); action {
		case "pause":
			b.setHijacked(ctx, true)
		case "resume":
			b.setHijacked(ctx, false)
		case "step":
			b.requestStep(ctx)
		}
	case "resize":
		b.setSize(ctx, safeInt(msg["cols"], 80, 1), safeInt(msg["rows"], 25, 1))
	case "session_token":
		if token, ok := msg["token"].(string); ok && token != "" {
			b.mu.Lock()
			b.resumeToken = token
			b.mu.Unlock()
			b.logger.Debug("term_bridge_resume_token", "worker_id", b.workerID)
		}
	case "resume_ok", "resume_failed":
		b.logger.Debug("term_bridge_resume_result", "worker_id", b.workerID, "type", mtype)
	default:
		b.mu.Lock()
		handler := b.customHandlers[mtype]
		b.mu.Unlock()
		if handler != nil {
			if err := handler(ctx, msg); err != nil {
				b.logger.Warn("term_bridge_custom_handler_error", "worker_id", b.workerID, "mtype", mtype, "error", err.Error())
			}
		}
	}
}

// Repaint sends the screen as it is: for a change that no output made.
func (b *TermBridge) Repaint() { b.sendSnapshot() }

// Say sends frames of the worker's own, in their order: control frames, and "term" for
// what a terminal is to print.
func (b *TermBridge) Say(frames []map[string]any) {
	for _, frame := range frames {
		if output, printed := frame["data"].(string); printed && frame["type"] == "term" {
			b.enqueueOutput(output)
			continue
		}
		b.enqueue(queuedFrame{control: frame})
	}
}

// stepper is a session that says when its screen is as its output so far has it: it
// neither prints nor says anything while do runs.
type stepper interface{ InStep(do func()) }

// sendSnapshot has the screen sent, of which nobody asked for in particular.
func (b *TermBridge) sendSnapshot() { b.sendScreen(nil) }

// sendScreen queues a snapshot frame from the live emulator or the cached
// latest snapshot, and with it reqID, that of the question that it answers, if it is an
// answer. What it shows is before it in the queue and nothing else is, so that a viewer
// neither misses anything nor has it twice. Port of _send_snapshot (routed through the
// send queue).
func (b *TermBridge) sendScreen(reqID any) {
	send := func() {
		frame := b.snapshotFrame()
		if frame == nil {
			return
		}
		if reqID != nil {
			frame["req_id"] = reqID
		}
		b.enqueue(queuedFrame{control: frame})
	}
	if session, steps := b.worker.Session().(stepper); steps {
		session.InStep(send)
		return
	}
	send()
}

// defaultPushDelay is defaults.SnapshotPushDebounceS as a duration.
var defaultPushDelay = time.Duration(defaults.SnapshotPushDebounceS * float64(time.Second))

// screenChanged has the screen sent once pushDelay is over, unasked: what the
// hub answers a reader with is the last screen it was sent. The changes until
// then are on that screen; one that comes while it is taken has it sent again.
// Port of _schedule_snapshot_push.
func (b *TermBridge) screenChanged() {
	b.mu.Lock()
	defer b.mu.Unlock()
	if b.screensOnRequest || b.pushArmed || !b.running {
		return
	}
	b.pushArmed = true
	time.AfterFunc(b.pushDelay, func() {
		b.mu.Lock()
		b.pushArmed = false
		running := b.running
		b.mu.Unlock()
		if running {
			b.sendSnapshot()
		}
	})
}

// snapshotFrame is the snapshot frame sendSnapshot sends, from the live
// emulator or the cached latest snapshot, or nil when there is no session.
// settleLoop hands it to the observer as the screen to record, so a screen
// recorded unasked is the one a viewer would have been sent.
func (b *TermBridge) snapshotFrame() map[string]any {
	session := b.worker.Session()
	if session == nil {
		return nil
	}
	b.AttachSession()
	snap := session.Snapshot()
	if snap == nil {
		b.mu.Lock()
		snap = b.latestSnapshot
		b.mu.Unlock()
	}
	if snap == nil {
		snap = map[string]any{}
	}
	frame := map[string]any{
		"type":               "snapshot",
		"screen":             snapString(snap, "screen", ""),
		"cursor":             snapCursor(snap),
		"cols":               snapInt(snap, "cols", 80),
		"rows":               snapInt(snap, "rows", 25),
		"screen_hash":        snapString(snap, "screen_hash", ""),
		"cursor_at_end":      snapBool(snap, "cursor_at_end", true),
		"has_trailing_space": snapBool(snap, "has_trailing_space", false),
		"prompt_detected":    snap["prompt_detected"],
		"ts":                 nowTS(),
	}
	if repaint, ok := snap["ansi_repaint"].(string); ok && repaint != "" {
		frame["ansi_repaint"] = repaint
	}
	return frame
}

// sendKeys forwards keystrokes to the session, swallowing errors. Port of
// _send_keys.
func (b *TermBridge) sendKeys(ctx context.Context, data string) {
	session := b.worker.Session()
	if session == nil {
		return
	}
	if err := session.Send(ctx, data); err != nil {
		b.logger.Debug("send_keys_failed", "worker_id", b.workerID, "error", err.Error())
	}
}

// requestStep asks the worker to allow one loop iteration, swallowing errors.
// Port of _request_step.
func (b *TermBridge) requestStep(ctx context.Context) {
	if err := b.worker.RequestStep(ctx); err != nil {
		b.logger.Debug("request_step_failed", "worker_id", b.workerID, "error", err.Error())
	}
}

// setSize resizes the session, swallowing errors. Port of _set_size.
func (b *TermBridge) setSize(ctx context.Context, cols, rows int) {
	session := b.worker.Session()
	if session == nil {
		return
	}
	if err := session.SetSize(ctx, cols, rows); err != nil {
		b.logger.Debug("set_size_failed", "worker_id", b.workerID, "error", err.Error())
	}
}

// setHijacked pauses/resumes the worker and queues a status frame — the status
// is queued even when the worker call fails. Port of _set_hijacked.
func (b *TermBridge) setHijacked(ctx context.Context, enabled bool) {
	if err := b.worker.SetHijacked(ctx, enabled); err != nil {
		b.logger.Debug("set_hijacked_failed", "worker_id", b.workerID, "error", err.Error())
	}
	b.enqueue(queuedFrame{control: map[string]any{"type": "status", "hijacked": enabled, "ts": nowTS()}})
}
