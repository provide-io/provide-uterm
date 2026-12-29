//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package shell

import (
	"cmp"
	"context"
	"fmt"
	"hash/fnv"
	"net/http"
	"slices"
	"sync"
	"time"
	"unicode/utf8"

	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/internal/diagnostics"
	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/screen"
)

// ConnectorConfig configures a UshellConnector. It mirrors the Python
// constructor keyword arguments (display_name, _config, extra_ctx); _config is
// intentionally unused (reserved), as in the reference.
type ConnectorConfig struct {
	// DisplayName is a human-readable name (defaults to the session id).
	DisplayName string
	// InputMode is advertised at welcome unless SetMode changes it first. Defaults to open.
	InputMode string
	// ExtraCtx seeds the dispatcher context Values (Python extra_ctx). Ignored
	// when Context is set.
	ExtraCtx map[string]any
	// Context provides the typed CF bindings (Env / Storage / ListKVSessions).
	// When nil a context with Values=ExtraCtx is built.
	Context *Context
	// Web makes each request that a command asks of the web, and refuses the one
	// that may not be made. A redirect is an answer to it: where that leads is
	// asked as another request. Nil goes wherever it is told.
	Web http.RoundTripper
	// Ready is told that something waits to be polled, for a caller that does not go
	// on asking. It must not wait, nor call the connector.
	Ready func()
}

// UshellConnector is an interactive REPL connector that needs no external
// process. It provides the same method set as the Python UshellConnector
// (SessionConnector protocol): Start/Stop/IsConnected, PollMessages,
// HandleInput, HandleControl, GetSnapshot, GetAnalysis, Clear, SetMode.
//
// It may be called from more than one goroutine. A command runs in the goroutine that
// hands in what was typed, and an animation in one of its own.
type UshellConnector struct {
	sessionID   string
	displayName string
	dispatcher  *CommandDispatcher
	ready       func()

	mu         sync.Mutex
	connected  bool
	welcomed   bool
	inputMode  string
	flowPaused bool
	buf        *LineBuffer
	// shown is what was handed out so far, for whoever comes late. Not what still waits:
	// nobody has seen that, and everybody is going to.
	shown      keptScreen
	pending    []pendingFrame
	animCancel context.CancelFunc
	animDone   chan struct{}
}

// pendingFrame is one that waits to be polled.
type pendingFrame struct {
	text  string
	drawn bool // of an animation, with which it goes
}

// maxPending is the most frames that wait to be polled before what moves waits for them.
const maxPending = 256

// NewUshellConnector builds a connector for the given session id.
func NewUshellConnector(sessionID string, cfg ConnectorConfig) *UshellConnector {
	dctx := cfg.Context
	if dctx == nil {
		dctx = &Context{Values: cfg.ExtraCtx}
	}
	display := cfg.DisplayName
	if display == "" {
		display = sessionID
	}
	dispatcher := NewCommandDispatcher(dctx)
	if cfg.Web != nil {
		dispatcher.web = cfg.Web
	}
	ready := cfg.Ready
	if ready == nil {
		ready = func() {}
	}
	return &UshellConnector{
		sessionID:   sessionID,
		inputMode:   cmp.Or(cfg.InputMode, "open"),
		displayName: display,
		buf:         NewLineBuffer(),
		dispatcher:  dispatcher,
		ready:       ready,
	}
}

// Start marks the connector connected.
func (c *UshellConnector) Start() {
	c.mu.Lock()
	defer c.mu.Unlock()
	c.connected = true
	c.ready()
}

// Stop marks the connector disconnected and ends the animation, if there is one.
func (c *UshellConnector) Stop() {
	c.mu.Lock()
	defer c.mu.Unlock()
	c.connected = false
	c.stopAnimation()
}

// IsConnected reports the connection state.
func (c *UshellConnector) IsConnected() bool {
	c.mu.Lock()
	defer c.mu.Unlock()
	return c.connected
}

// PollMessages returns the welcome frames on the first call after connect, then what
// [UshellConnector.Type] and an animation had to show since the call before. Port of
// poll_messages.
func (c *UshellConnector) PollMessages() []Frame {
	c.mu.Lock()
	defer c.mu.Unlock()
	if !c.connected || c.flowPaused {
		return nil
	}
	var frames []Frame
	if !c.welcomed {
		c.welcomed = true
		frames = []Frame{WorkerHello(c.inputMode), c.handOut(Banner + Prompt)}
	}
	for _, waiting := range c.pending {
		frames = append(frames, c.handOut(waiting.text))
	}
	c.pending = nil
	return frames
}

// handOut is the frame of text, which whoever asked is given and whoever comes late sees.
// The caller holds c.mu. Port of _hand_out.
func (c *UshellConnector) handOut(text string) Frame {
	c.shown.add(text)
	return Term(text)
}

// HandleInput processes raw keystroke data and returns terminal frames. Port of
// handle_input.
func (c *UshellConnector) HandleInput(ctx context.Context, data string) (frames []Frame) {
	c.run(ctx, data, func(text string) { frames = append(frames, c.handOut(text)) })
	return frames
}

// Type processes raw keystroke data, and has what there is to show polled as it comes:
// the echo before the command has an answer.
func (c *UshellConnector) Type(ctx context.Context, data string) {
	c.run(ctx, data, func(text string) {
		c.pending = append(c.pending, pendingFrame{text: text})
		c.ready()
	})
}

// run carries out what was typed, and calls show with each output, with c.mu held.
func (c *UshellConnector) run(ctx context.Context, data string, show func(text string)) {
	c.mu.Lock()
	c.buf.Feed(data)
	completed := c.buf.TakeCompleted()
	if echo := c.buf.TakeEcho(); echo != "" {
		show(echo)
	}
	c.mu.Unlock()

	logger := diagnostics.GetLogger(ctx, "provide.uterm.shell")
	for _, line := range completed {
		logger.Debug("dispatch")
		if line == string(ctrlC) {
			c.mu.Lock()
			c.stopAnimation()
			c.mu.Unlock()
		}
		result := c.dispatcher.Dispatch(ctx, line)
		if result.Animated != nil {
			if !c.startAnimation(*result.Animated) {
				return
			}
			continue
		}
		c.mu.Lock()
		for _, text := range result.Text {
			show(text)
		}
		c.mu.Unlock()
	}
}

// stopAnimation ends the animation, if there is one, and drops what it drew and nobody
// has seen yet. Whoever ends it has the prompt or the next frames to show. The caller
// holds c.mu. Port of _stop_animation.
func (c *UshellConnector) stopAnimation() {
	if c.animCancel != nil {
		c.animCancel()
		c.animCancel = nil
	}
	c.pending = slices.DeleteFunc(c.pending, func(waiting pendingFrame) bool { return waiting.drawn })
}

// startAnimation has result take the place of the animation before it. If the session has
// ended nobody would end this one: it does not begin, and the answer is false.
func (c *UshellConnector) startAnimation(result AnimatedResult) bool {
	c.mu.Lock()
	defer c.mu.Unlock()
	c.stopAnimation()
	if !c.connected {
		return false
	}
	ctx, cancel := context.WithCancel(context.Background())
	c.animCancel, c.animDone = cancel, make(chan struct{})
	go c.streamAnimation(ctx, c.animDone, result)
	return true
}

// streamAnimation draws the frames, one at a time, and the prompt after the last. Port of
// _stream_animation.
func (c *UshellConnector) streamAnimation(ctx context.Context, done chan struct{}, result AnimatedResult) {
	defer close(done)
	delay := 100 * time.Millisecond
	if result.FPS > 0 {
		delay = time.Duration(float64(time.Second) / result.FPS)
	}
	for again := true; again; again = result.Loop && len(result.Frames) > 0 {
		for _, frame := range result.Frames {
			for again := true; again; again = c.standsStill() {
				select {
				case <-ctx.Done():
					return
				case <-time.After(delay):
				}
			}
			c.draw(ctx, frame)
		}
	}
	c.draw(ctx, Prompt)
}

// standsStill says that nobody can follow what moves now, which waits then, so that it is no
// film of the past afterwards.
func (c *UshellConnector) standsStill() bool {
	c.mu.Lock()
	defer c.mu.Unlock()
	return c.flowPaused || len(c.pending) >= maxPending
}

// draw has text polled, unless the animation that it is of was ended.
func (c *UshellConnector) draw(ctx context.Context, text string) {
	c.mu.Lock()
	defer c.mu.Unlock()
	if ctx.Err() != nil {
		return
	}
	c.pending = append(c.pending, pendingFrame{text, true})
	c.ready()
}

// waitAnimDone returns the current animation's completion channel, or nil when
// no animation has run. The channel is closed when the streaming goroutine
// exits.
func (c *UshellConnector) waitAnimDone() <-chan struct{} {
	c.mu.Lock()
	defer c.mu.Unlock()
	return c.animDone
}

// HandleControl handles flow_pause / flow_resume backpressure and
// snapshot_request; hijack actions (pause/resume/step) are no-ops. Port of
// handle_control.
func (c *UshellConnector) HandleControl(action string) []Frame {
	switch action {
	case "flow_pause":
		c.mu.Lock()
		c.flowPaused = true
		c.mu.Unlock()
	case "flow_resume":
		c.mu.Lock()
		c.flowPaused = false
		c.ready()
		c.mu.Unlock()
	case "snapshot_request":
		return []Frame{c.GetSnapshot()}
	}
	return nil
}

// GetSnapshot returns a fresh screen snapshot frame: what was handed out, as far as it can
// still be seen. Port of get_snapshot.
func (c *UshellConnector) GetSnapshot() Frame {
	c.mu.Lock()
	current := c.buf.CurrentLine()
	screen := c.shown.text
	c.mu.Unlock()

	// Of an empty screen a viewer takes it as it is, and the welcome comes next.
	cursor := map[string]int{"x": 0, "y": 0}
	if screen != "" {
		cursor = map[string]int{"x": utf8.RuneCountInString(Prompt) + utf8.RuneCountInString(current), "y": 1}
	}
	return Frame{
		"type":               "snapshot",
		"screen":             screen,
		"cursor":             cursor,
		"cols":               80,
		"rows":               24,
		"screen_hash":        screenHash(screen),
		"cursor_at_end":      true,
		"has_trailing_space": false,
		"prompt_detected":    map[string]string{"prompt_id": "ushell_prompt"},
		"ts":                 nowTS(),
	}
}

// GetAnalysis returns a human-readable analysis string. Port of get_analysis.
func (c *UshellConnector) GetAnalysis() string {
	c.mu.Lock()
	connected := c.connected
	current := c.buf.CurrentLine()
	c.mu.Unlock()
	is := "False"
	if connected {
		is = "True"
	}
	return fmt.Sprintf("[ushell analysis — session: %s]\nconnected: %s\ncurrent_line: %s", c.sessionID, is, screen.PyStrRepr(current))
}

// Clear discards the current line and returns a clear-screen frame. Port of clear.
func (c *UshellConnector) Clear() []Frame {
	c.mu.Lock()
	defer c.mu.Unlock()
	c.buf.Clear()
	return []Frame{c.handOut(ClearScreen + Prompt)}
}

// SetMode advertises the new mode and keeps it for the welcome.
func (c *UshellConnector) SetMode(mode string) []Frame {
	c.mu.Lock()
	defer c.mu.Unlock()
	c.inputMode = mode
	return []Frame{WorkerHello(mode)}
}

// screenHash derives a short, deterministic hash of screen. Deviation: the
// Python str(hash(screen))[:16] uses Python's process-local, non-portable
// hash; this uses FNV-1a. Both are session-local snapshot hints, not wire
// contracts.
func screenHash(screen string) string {
	h := fnv.New64a()
	_, _ = h.Write([]byte(screen))
	s := fmt.Sprintf("%d", h.Sum64())
	if len(s) > 16 {
		s = s[:16]
	}
	return s
}
