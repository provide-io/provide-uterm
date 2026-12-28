//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

// Package sessionlogger provides the JSONL session logger for recording BBS
// sessions. Port of provide.uterm.session_logger.
//
// The Logger field accepts any *slog.Logger; wire it to
// provide-telemetry's GetLogger in application code so records flow through
// the shared telemetry pipeline.
package sessionlogger

import (
	"context"
	"encoding/base64"
	"log/slog"
	"runtime/pprof"
	"sync"
	"sync/atomic"
	"time"

	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/internal/diagnostics"
	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/recording"
	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/redaction"
	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/screen"
	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/session"
)

// ControlChannelMode selects whether wire-level control-channel traffic is
// recorded.
type ControlChannelMode string

// Control-channel recording modes.
const (
	// ModeExclude drops wire/control records (the default).
	ModeExclude ControlChannelMode = "exclude"
	// ModeWire records raw wire chunks and decoded control frames.
	ModeWire ControlChannelMode = "wire"
)

// Options configure a SessionLogger.
type Options struct {
	// MaxBytes caps total bytes written; 0 = unlimited.
	MaxBytes int
	// ControlChannelMode defaults to ModeExclude.
	ControlChannelMode ControlChannelMode
	// Redactor, when set, rewrites logged text.
	Redactor redaction.Redactor
	// FlushInterval is the periodic flush cadence; zero selects 5s.
	FlushInterval time.Duration
	// BatchSize triggers a flush when the buffer reaches it; zero selects 100.
	BatchSize int
	// Logger receives quota/flush warnings; nil selects the SDK logger.
	Logger *slog.Logger
	// Instance names the session instance this logger records for. Every
	// Start passes it to the store, which continues the recording on file only
	// when the same instance started it (a reconnect) and otherwise begins
	// afresh, so a later session reusing the id never inherits this one's
	// entries. "" asks for a fresh recording on every Start.
	Instance string
}

// SessionLogger is an async session recorder over a pluggable
// recording.Store. Each log entry is a JSON object with at minimum
// {"ts": ..., "event": ..., "data": {...}}.
type SessionLogger struct {
	store              recording.Store
	maxBytes           int
	controlChannelMode ControlChannelMode
	redactor           redaction.Redactor
	flushInterval      time.Duration
	batchSize          int
	logger             *slog.Logger
	instance           string

	mu        sync.Mutex
	sessionID string
	context   map[string]string
	// bytesWritten and quotaWarned are atomics so every Log* entry point can
	// check the quota before redacting without taking mu; writes to
	// bytesWritten still happen under mu, in writeEvent.
	bytesWritten atomic.Int64
	quotaWarned  atomic.Bool
	buffer       []recording.Event

	flushStop chan struct{}
	flushDone chan struct{}
}

// New creates a SessionLogger over store.
func New(store recording.Store, opts Options) *SessionLogger {
	if opts.ControlChannelMode == "" {
		opts.ControlChannelMode = ModeExclude
	}
	if opts.FlushInterval == 0 {
		opts.FlushInterval = 5 * time.Second
	}
	if opts.BatchSize == 0 {
		opts.BatchSize = 100
	}
	if opts.Logger == nil {
		opts.Logger = diagnostics.GetLogger(context.Background(), "provide.uterm.sessionlogger")
	}
	return &SessionLogger{
		store:              store,
		maxBytes:           opts.MaxBytes,
		controlChannelMode: opts.ControlChannelMode,
		redactor:           opts.Redactor,
		flushInterval:      opts.FlushInterval,
		batchSize:          opts.BatchSize,
		logger:             diagnostics.Protect(opts.Logger),
		instance:           opts.Instance,
	}
}

// Start begins a recording session.
func (l *SessionLogger) Start(sessionID string) error {
	l.mu.Lock()
	l.sessionID = sessionID
	l.mu.Unlock()

	metadata := map[string]any{"started_at": float64(time.Now().UnixNano()) / 1e9}
	if l.instance != "" {
		metadata[recording.InstanceKey] = l.instance
	}
	if err := l.store.StartSession(sessionID, metadata); err != nil {
		return err
	}

	meta, err := l.store.RecordingMeta(sessionID)
	if err != nil {
		return err
	}
	l.mu.Lock()
	l.bytesWritten.Store(meta.SizeBytes)
	l.flushStop = make(chan struct{})
	l.flushDone = make(chan struct{})
	l.mu.Unlock()

	go l.periodicFlush(l.flushStop, l.flushDone)
	return nil
}

// Stop finalizes the recording session, flushing buffered entries.
func (l *SessionLogger) Stop() error {
	l.mu.Lock()
	stop, done := l.flushStop, l.flushDone
	l.flushStop, l.flushDone = nil, nil
	l.mu.Unlock()
	if stop != nil {
		close(stop)
		<-done
	}

	if err := l.Flush(); err != nil {
		return err
	}
	l.mu.Lock()
	sessionID := l.sessionID
	l.mu.Unlock()
	if sessionID != "" {
		return l.store.EndSession(sessionID)
	}
	return nil
}

// LogSend logs sent keystrokes (redacted, with CP437 wire bytes).
func (l *SessionLogger) LogSend(keys string) error {
	if l.quotaReached() {
		return nil
	}
	keys = l.redactText(keys)
	payload := screen.EncodeCP437(keys)
	return l.writeEvent("send", map[string]any{
		"keys":      keys,
		"bytes_b64": base64.StdEncoding.EncodeToString(payload),
	})
}

// LogSendMasked logs a credential send without capturing the actual value.
func (l *SessionLogger) LogSendMasked(byteCount int) error {
	return l.writeEvent("send", map[string]any{
		"keys":       "***",
		"bytes_b64":  base64.StdEncoding.EncodeToString([]byte("***")),
		"masked":     true,
		"byte_count": byteCount,
	})
}

// LogScreen logs a screen snapshot with its raw bytes.
func (l *SessionLogger) LogScreen(snapshot session.Snapshot, raw []byte) error {
	if l.quotaReached() {
		return nil
	}
	rawText := l.redactText(screen.DecodeCP437(raw))
	rawBytes := screen.EncodeCP437(rawText)
	data := l.redactPayload(snapshotData(snapshot))
	data["raw"] = rawText
	data["raw_bytes_b64"] = base64.StdEncoding.EncodeToString(rawBytes)
	return l.writeEvent("read", data)
}

// LogScreenFrame logs a snapshot given as the wire frame (a decoded snapshot
// control message) with its raw bytes. This is the reference's log_screen
// exactly: every key of the frame is kept, the frame redacted as a whole
// through redactPayload, and "raw"/"raw_bytes_b64" added. LogScreen, which
// takes the emulator's struct, writes that struct's own field set instead; a
// hosted session records the frames it actually sent, so it uses this one.
func (l *SessionLogger) LogScreenFrame(frame map[string]any, raw []byte) error {
	if l.quotaReached() {
		return nil
	}
	rawText := l.redactText(screen.DecodeCP437(raw))
	rawBytes := screen.EncodeCP437(rawText)
	data := l.redactPayload(frame)
	data["raw"] = rawText
	data["raw_bytes_b64"] = base64.StdEncoding.EncodeToString(rawBytes)
	return l.writeEvent("read", data)
}

// snapshotData converts a snapshot to the Python dict shape. LogScreen
// redacts it as a whole through redactPayload, exactly as the reference
// redacts the snapshot dict it is handed.
func snapshotData(snap session.Snapshot) map[string]any {
	data := map[string]any{
		"screen":             snap.Screen,
		"screen_hash":        snap.ScreenHash,
		"cursor":             map[string]any{"x": snap.Cursor.X, "y": snap.Cursor.Y},
		"cols":               snap.Cols,
		"rows":               snap.Rows,
		"term":               snap.Term,
		"cursor_at_end":      snap.CursorAtEnd,
		"has_trailing_space": snap.HasTrailingSpace,
		"raw_tail":           snap.RawTail,
		"captured_at":        snap.CapturedAt,
	}
	if snap.PromptDetected != nil {
		data["prompt_detected"] = map[string]any{
			"prompt_id":  snap.PromptDetected.PromptID,
			"input_type": snap.PromptDetected.InputType,
			"is_idle":    snap.PromptDetected.IsIdle,
			"kv_data":    snap.PromptDetected.KVData,
		}
	}
	return data
}

// LogEvent logs an arbitrary named event. data is redacted like a screen
// (see redactPayload): callers put terminal-derived text here -- detector
// annotations quote the matched command line, runtime errors carry the error
// text -- so recording it verbatim would store the secret the screen beside it
// had redacted.
func (l *SessionLogger) LogEvent(event string, data map[string]any) error {
	if l.quotaReached() {
		return nil
	}
	return l.writeEvent(event, l.redactPayload(data))
}

// LogWire logs a raw wire chunk when wire-mode recording is enabled.
// direction is "send" or "recv".
func (l *SessionLogger) LogWire(direction, text string) error {
	if l.controlChannelMode != ModeWire || l.quotaReached() {
		return nil
	}
	text = l.redactText(text)
	return l.writeEvent("wire_"+direction, map[string]any{
		"text":      text,
		"bytes_b64": base64.StdEncoding.EncodeToString([]byte(text)),
	})
}

// LogControl logs a decoded control frame when wire-mode recording is
// enabled. direction is "send" or "recv". Key-aware: a resume/session_token
// frame is a bare {"token": ...} with no `token=` context for the text rules,
// so such values are masked by field name. Depth-capped, since inbound frames
// are attacker-shaped.
func (l *SessionLogger) LogControl(direction string, control map[string]any) error {
	if l.controlChannelMode != ModeWire || l.quotaReached() {
		return nil
	}
	return l.writeEvent("control_"+direction, map[string]any{"control": l.redactPayload(control)})
}

// SetContext sets metadata context attached to subsequent log entries.
func (l *SessionLogger) SetContext(context map[string]string) {
	l.mu.Lock()
	defer l.mu.Unlock()
	l.context = make(map[string]string, len(context))
	for k, v := range context {
		l.context[k] = v
	}
}

// ClearContext clears the metadata context.
func (l *SessionLogger) ClearContext() {
	l.mu.Lock()
	defer l.mu.Unlock()
	l.context = nil
}

// Flush manually flushes buffered log entries.
func (l *SessionLogger) Flush() error {
	l.mu.Lock()
	defer l.mu.Unlock()
	return l.flushLocked()
}

func (l *SessionLogger) writeEvent(event string, data map[string]any) error {
	l.mu.Lock()
	defer l.mu.Unlock()

	if l.quotaReached() {
		return nil
	}

	record := recording.Event{
		"ts":    float64(time.Now().UnixNano()) / 1e9,
		"event": event,
		"data":  data,
	}
	if l.sessionID != "" {
		record["session_id"] = l.sessionID
	}
	if len(l.context) > 0 {
		ctx := make(map[string]string, len(l.context))
		for k, v := range l.context {
			ctx[k] = v
		}
		record["ctx"] = ctx
	}

	l.buffer = append(l.buffer, record)
	// Counted as the reference counts it, len(json.dumps(record)) + 1 under
	// CPython's defaults, so the quota runs out at the same entry.
	size, err := recording.PyJSONSize(record)
	if err != nil {
		return err
	}
	l.bytesWritten.Add(int64(size + 1))

	if len(l.buffer) >= l.batchSize {
		return l.flushLocked()
	}
	return nil
}

// flushLocked flushes the buffer while holding l.mu. The buffer is cleared
// only after AppendEvents succeeds, so a failed flush keeps the batch for the
// next attempt.
func (l *SessionLogger) flushLocked() error {
	if len(l.buffer) == 0 || l.sessionID == "" {
		return nil
	}
	batch := make([]recording.Event, len(l.buffer))
	copy(batch, l.buffer)
	if err := l.store.AppendEvents(l.sessionID, batch); err != nil {
		return err
	}
	l.buffer = l.buffer[:0]
	return nil
}

// periodicFlush retries flushes on a fixed cadence until stopped. A transient
// store failure must not kill the flusher: the batch stays buffered and the
// next tick retries it.
func (l *SessionLogger) periodicFlush(stop <-chan struct{}, done chan<- struct{}) {
	pprof.SetGoroutineLabels(pprof.WithLabels(context.Background(), pprof.Labels("uterm.operation", "recording.flush")))
	defer close(done)
	ticker := time.NewTicker(l.flushInterval)
	defer ticker.Stop()
	for {
		select {
		case <-stop:
			return
		case <-ticker.C:
			if err := l.Flush(); err != nil {
				l.mu.Lock()
				sessionID := l.sessionID
				l.mu.Unlock()
				l.logger.Warn("session_logger_periodic_flush_failed",
					"session_id", sessionID)
			}
		}
	}
}

func (l *SessionLogger) redactText(value string) string {
	return redaction.RedactText(value, l.redactor)
}

// QuotaReached reports whether the byte quota is spent, so nothing more will
// be written: true when MaxBytes is set and the bytes written have reached
// it. Port of SessionLogger.quota_reached. Unlike quotaReached it has no side
// effect -- asking spends no warning -- so a caller can check it before
// building something only to have it dropped (a recorder's settled screen).
func (l *SessionLogger) QuotaReached() bool {
	return l.maxBytes > 0 && l.bytesWritten.Load() >= int64(l.maxBytes)
}

// quotaReached reports (warning once) whether the byte quota is exhausted.
// Every Log* entry point checks it before redacting, so nothing is redacted
// for a record writeEvent would only drop; it reads atomics and takes no
// lock, so the check costs nothing on the hot path. writeEvent re-checks it
// under mu, since another goroutine may cross the quota in between.
func (l *SessionLogger) quotaReached() bool {
	if l.maxBytes <= 0 || l.bytesWritten.Load() < int64(l.maxBytes) {
		return false
	}
	if l.quotaWarned.CompareAndSwap(false, true) {
		l.logger.Warn("session_logger_quota_reached — further writes suppressed")
	}
	return true
}

// redactPayload returns the recordable copy of a caller payload: screens,
// named events and control frames. With a redactor, every string is
// redacted, sensitive-key values are masked and anything nested past the
// depth cap is replaced (redaction.RedactStructure). Without one, strings and
// keys are recorded verbatim but the containers are still rebuilt by the same
// walker (a deep copy, same depth cap), so a caller that mutates any nested
// map or slice after logging cannot rewrite the buffered record.
func (l *SessionLogger) redactPayload(data map[string]any) map[string]any {
	redactor, keyAware := l.redactor, true
	if redactor == nil {
		redactor, keyAware = verbatim, false
	}
	out, _ := redaction.RedactStructure(data, redactor, redaction.StructureOptions{KeyAware: keyAware}).(map[string]any)
	if out == nil {
		out = map[string]any{}
	}
	return out
}

// verbatim is the identity redactor the no-redactor path deep-copies with.
func verbatim(text string) string { return text }
