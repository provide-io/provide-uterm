//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package bridge

import (
	"context"
	"errors"
	"log/slog"
	"net/http"
	"net/url"
	"strings"
	"sync"
	"time"

	"github.com/coder/websocket"

	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/controlchannel"
	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/defaults"
	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/egress"
	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/internal/diagnostics"
	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/screen"
)

// Port of provide.uterm.server.bridge.worker_link.TermBridge — the worker-side
// WebSocket client that connects to the manager/hub endpoint
// /ws/worker/{worker_id}/term and speaks the inline DLE/STX control channel.
//
// It forwards live terminal output (worker → hub → browsers), answers snapshot
// requests, and applies hijack control + input from the hub. Beyond the Python
// worker_link it also drives the worker-side handshake this Go port
// consolidates: it emits a worker_hello carrying the protocol range +
// input_mode + capabilities on connect, optionally an inline heartbeat, and a
// resume-token lifecycle (send resume on connect when a token is held, capture
// session_token frames from the hub).
//
// Deviations from the Python module:
//   - All socket writes go through one send goroutine reading a single queue.
//     Snapshot/status/hello frames are enqueued rather than written to the
//     socket directly, because coder/websocket requires serialized writes; the
//     Python code writes snapshots straight to the socket.
//   - Terminal output is carried byte-faithfully as latin-1 via
//     controlchannel.WSBytesToChannelStr, matching the Go control-channel /
//     emulator pipeline (CP437 decoding happens once inside the emulator). The
//     Python worker_link decodes raw bytes as CP437 into the term data string.

// WatchFunc is the screen-update callback a Session invokes: snapshot is the
// latest screen state, raw is the new raw output bytes.
type WatchFunc func(snapshot map[string]any, raw []byte)

// Session is the minimal worker terminal-session interface TermBridge needs.
// Port of the WorkerSession protocol.
type Session interface {
	// AddWatch registers a callback invoked on each screen update.
	AddWatch(fn WatchFunc)
	// Send delivers keystrokes to the remote terminal.
	Send(ctx context.Context, data string) error
	// SetSize resizes the terminal.
	SetSize(ctx context.Context, cols, rows int) error
	// Snapshot returns the current emulator snapshot, or nil when unavailable.
	Snapshot() map[string]any
}

// Worker is the minimal worker interface TermBridge needs. Port of the Worker
// protocol.
type Worker interface {
	// Session returns the active session, or nil when disconnected.
	Session() Session
	// SetHijacked pauses (true) or resumes (false) automation.
	SetHijacked(ctx context.Context, enabled bool) error
	// RequestStep allows one loop iteration while hijacked.
	RequestStep(ctx context.Context) error
}

// EndingWorker is a Worker whose session may end by itself: its program is done, or its
// peer hung up. A session that did is not worth another connection.
type EndingWorker interface {
	Worker
	// Ended is closed when the session has ended and its watchers were given all of its
	// output; nil for a session that is not there.
	Ended() <-chan struct{}
}

// ErrUpstreamEnded is why a bridge gave up whose worker's session ended by itself.
var ErrUpstreamEnded = errors.New("the session's program or peer ended")

// ErrReplaced is why a bridge gave up whose hub has another worker under its id. Coming
// back would displace that one, and it this one, for ever.
var ErrReplaced = errors.New("another worker took over this session")

// MessageHandler is an app-specific control-message handler registered via
// RegisterMessageHandler. It receives the full decoded control message.
type MessageHandler func(ctx context.Context, msg map[string]any) error

// Config configures a TermBridge.
type Config struct {
	// Worker is the object driven by hub control frames (required).
	Worker Worker
	// WorkerID is the unique identifier used in the WebSocket URL (required).
	WorkerID string
	// ManagerURL is the base manager/hub URL (http:// or https://; required).
	ManagerURL string
	// InputMode is advertised in the worker_hello ("open" default, or
	// "hijack").
	InputMode string
	// MaxWSMessageBytes bounds a single WS message (floored at 1024, default
	// 1 MiB).
	MaxWSMessageBytes int
	// Capabilities, when non-empty, is advertised in the worker_hello.
	Capabilities map[string]any
	// HeartbeatInterval, when > 0, enables an inline heartbeat frame at that
	// cadence.
	HeartbeatInterval time.Duration
	// ResumeToken, when non-empty, is sent as a resume frame on every connect.
	ResumeToken string
	// Encoding selects how raw terminal bytes become the term-frame string:
	// "cp437" (default — matches the Python worker_link, which decodes BBS
	// output to Unicode box-drawing before framing), "latin-1" (the
	// byte-faithful shim) or "utf-8" (the session's watchers are given whole
	// characters of it).
	Encoding string
	// DialTimeout bounds a single connection attempt (default 30s).
	DialTimeout time.Duration
	// BearerToken, when non-empty, is sent as "Authorization: Bearer <token>"
	// on the worker handshake. A hub configured with a worker token closes the
	// socket 1008 without it (Python passes the same header from
	// HostedSessionRuntime._run).
	BearerToken string
	// Logger is the structured logger; nil falls back to the telemetry logger.
	Logger *slog.Logger
	// Observer, when set, sees each connection's traffic (see Observer); a
	// hosted session records itself through it.
	Observer Observer
	// RecordScreens, with an Observer, runs a settle loop on each
	// connection that offers the observer the session's screen (see
	// settleLoop): set when the session records its own screen as it
	// changes (recording.screen_interval_s > 0). Off, no ticker runs.
	RecordScreens bool
	// ScreensOnRequest keeps a changed screen from being sent unasked (see
	// screenChanged): for a session that only passes on what somebody else's
	// terminal shows, as the reference's capture connector does.
	ScreensOnRequest bool
	// NextWait, when set, says how long to wait before each further attempt to connect,
	// however well the last one went; nil waits as the bridge does by itself.
	NextWait func() time.Duration
	// GaveUp, when set, is called when the bridge has stopped by itself, which it does
	// when another connection cannot help. It must not call Stop, which waits for it.
	GaveUp func(why error)
}

// defaultReconnectBackoff mirrors the Python _RECONNECT_BACKOFF tuple.
var defaultReconnectBackoff = []time.Duration{
	1 * time.Second, 2 * time.Second, 5 * time.Second, 10 * time.Second, 30 * time.Second,
}

// TermBridge is the worker-side WebSocket bridge to the hub.
type TermBridge struct {
	worker            Worker
	workerID          string
	managerURL        string
	maxWSMessageBytes int
	capabilities      map[string]any
	encoding          string
	heartbeatInterval time.Duration
	dialTimeout       time.Duration
	bearerToken       string
	logger            *slog.Logger
	observer          Observer
	recordScreens     bool
	screensOnRequest  bool
	gaveUp            func(why error)

	nextWait func() time.Duration
	// reconnectBackoff is the backoff schedule (overridable in tests).
	reconnectBackoff []time.Duration
	// settleTick is how often a recorded connection's settle loop offers the
	// observer the screen (overridable in tests). See settleLoop.
	settleTick time.Duration
	// pushDelay is how long a changed screen waits for more changes before it
	// is sent (overridable in tests). See screenChanged.
	pushDelay time.Duration

	sendQ chan queuedFrame

	mu              sync.Mutex
	inputMode       string // what the next worker_hello announces
	running         bool
	cancel          context.CancelFunc
	done            chan struct{}
	attachedSession Session
	latestSnapshot  map[string]any
	pushArmed       bool // a changed screen waits to be sent
	resumeToken     string
	customHandlers  map[string]MessageHandler
	// endErr is what ended the current connection: the first error a send or
	// receive loop stopped on. See setConnErr.
	endErr error
}

// queuedFrame is one pending outbound message. isTerm selects raw terminal data
// (encoded via EncodeTerminalData); otherwise control carries a control-frame
// payload (encoded via EncodeControlFrame). Port of _encode_bridge_frame's two
// branches.
type queuedFrame struct {
	isTerm  bool
	data    string
	control map[string]any
	last    bool // nothing to send: the connection ends when all before it was sent
}

// SetInputMode has the worker_hello of the next connection announce mode: a
// worker that reconnects must not put its session back in an earlier one.
func (b *TermBridge) SetInputMode(mode string) {
	b.mu.Lock()
	defer b.mu.Unlock()
	b.inputMode = mode
}

// New builds a TermBridge from cfg.
func New(cfg Config) *TermBridge {
	logger := cfg.Logger
	if logger == nil {
		logger = diagnostics.GetLogger(context.Background(), "provide.uterm.bridge.worker_link")
	}
	maxBytes := cfg.MaxWSMessageBytes
	if maxBytes < 1024 {
		maxBytes = 1_048_576
	}
	mode := cfg.InputMode
	if mode == "" {
		mode = "open"
	}
	dialTimeout := cfg.DialTimeout
	if dialTimeout <= 0 {
		dialTimeout = 30 * time.Second
	}
	encoding := cfg.Encoding
	if encoding == "" {
		encoding = "cp437"
	}
	var observer Observer = NopObserver{}
	if cfg.Observer != nil {
		observer = cfg.Observer
	}
	return &TermBridge{
		worker:            cfg.Worker,
		workerID:          cfg.WorkerID,
		managerURL:        cfg.ManagerURL,
		inputMode:         mode,
		maxWSMessageBytes: maxBytes,
		capabilities:      cfg.Capabilities,
		encoding:          encoding,
		heartbeatInterval: cfg.HeartbeatInterval,
		dialTimeout:       dialTimeout,
		bearerToken:       cfg.BearerToken,
		logger:            diagnostics.Protect(logger),
		observer:          observer,
		recordScreens:     cfg.RecordScreens && cfg.Observer != nil,
		screensOnRequest:  cfg.ScreensOnRequest,
		gaveUp:            cfg.GaveUp,
		nextWait:          cfg.NextWait,
		reconnectBackoff:  defaultReconnectBackoff,
		settleTick:        defaultSettleTick,
		pushDelay:         defaultPushDelay,
		sendQ:             make(chan queuedFrame, 2000),
		resumeToken:       cfg.ResumeToken,
		customHandlers:    map[string]MessageHandler{},
	}
}

// encodeTermBytes converts raw terminal bytes to the term-frame string using
// the configured encoding. The Python worker_link decodes with
// encoding="cp437" (errors="replace") by default, so downstream consumers see
// Unicode box-drawing; "latin-1" keeps the byte-faithful shim, and "utf-8" is text
// already.
func (b *TermBridge) encodeTermBytes(raw []byte) string {
	switch b.encoding {
	case "utf-8":
		return screen.DecodeUTF8(raw)
	case "latin-1":
		return controlchannel.WSBytesToChannelStr(raw)
	default:
		return screen.DecodeCP437(raw)
	}
}

// RegisterMessageHandler registers an app-specific control-message handler.
// It is invoked for control messages whose "type" is not handled by the
// built-in dispatch (snapshot_req/control/resize/...). Re-registering a type
// replaces the prior handler. Port of register_message_handler.
func (b *TermBridge) RegisterMessageHandler(messageType string, handler MessageHandler) {
	b.mu.Lock()
	b.customHandlers[messageType] = handler
	b.mu.Unlock()
}

// ResumeToken returns the resume token currently held (captured from the hub or
// seeded via Config).
func (b *TermBridge) ResumeToken() string {
	b.mu.Lock()
	defer b.mu.Unlock()
	return b.resumeToken
}

// toWSURL converts a manager base URL to its ws:// / wss:// form and appends
// path. Port of _to_ws_url.
func toWSURL(managerURL, path string) string {
	base := strings.TrimRight(managerURL, "/")
	switch {
	case strings.HasPrefix(base, "https://"):
		base = "wss://" + base[len("https://"):]
	case strings.HasPrefix(base, "http://"):
		base = "ws://" + base[len("http://"):]
	}
	return base + path
}

// AttachSession registers a watch on the worker's current session to forward
// terminal output. Idempotent. Port of attach_session.
func (b *TermBridge) AttachSession() {
	session := b.worker.Session()
	b.mu.Lock()
	if session == nil || b.attachedSession == session {
		b.mu.Unlock()
		return
	}
	b.attachedSession = session
	b.mu.Unlock()

	session.AddWatch(func(snapshot map[string]any, raw []byte) {
		if resized, _ := snapshot["resized"].(bool); resized && len(raw) == 0 {
			// The session changed size without any output (a capture
			// session's geometry frame). The hub learns sizes from
			// snapshots, and broadcasts a worker's snapshot to every viewer,
			// so repaint it now rather than wait for one to be asked for.
			b.sendSnapshot()
			return
		}
		b.mu.Lock()
		b.latestSnapshot = snapshot
		b.mu.Unlock()
		if len(raw) == 0 {
			return
		}
		b.enqueueOutput(b.encodeTermBytes(raw))
		b.screenChanged()
	})
}

// enqueueOutput has what the terminal printed sent. The hub keeps so many characters of
// one event and no more, and a client that comes back reads the events: what is longer
// goes in pieces.
func (b *TermBridge) enqueueOutput(data string) {
	for data != "" {
		piece := screen.FirstChars(data, defaults.MaxEventDataChars)
		if !b.enqueue(queuedFrame{isTerm: true, data: piece}) {
			b.logger.Debug("term_bridge_drop", "worker_id", b.workerID, "reason", "queue_full")
			break
		}
		data = data[len(piece):]
	}
}

// enqueue offers a frame to the send queue, dropping it (returning false) when
// the queue is full. Mirrors the Python put_nowait + QueueFull drop.
func (b *TermBridge) enqueue(f queuedFrame) bool {
	select {
	case b.sendQ <- f:
		return true
	default:
		return false
	}
}

// Start launches the reconnecting bridge goroutine. Idempotent. Port of start.
func (b *TermBridge) Start(ctx context.Context) {
	b.mu.Lock()
	if b.running {
		b.mu.Unlock()
		return
	}
	b.running = true
	runCtx, cancel := context.WithCancel(ctx)
	b.cancel = cancel
	done := make(chan struct{})
	b.done = done
	b.mu.Unlock()

	go func() {
		defer close(done)
		b.run(runCtx)
	}()
}

// Stop signals the bridge to stop and waits for it to clean up. Port of stop.
func (b *TermBridge) Stop() {
	b.mu.Lock()
	b.running = false
	cancel := b.cancel
	done := b.done
	b.mu.Unlock()
	if cancel != nil {
		cancel()
	}
	if done != nil {
		<-done
	}
}

func (b *TermBridge) isRunning() bool {
	b.mu.Lock()
	defer b.mu.Unlock()
	return b.running
}

func (b *TermBridge) setRunning(v bool) {
	b.mu.Lock()
	b.running = v
	b.mu.Unlock()
}

// run is the reconnect loop. Port of _run.
func (b *TermBridge) run(ctx context.Context) {
	wsURL := toWSURL(b.managerURL, "/ws/worker/"+b.workerID+"/term")
	b.logger.Info("term_bridge_connecting", "worker_id", b.workerID, "url", egress.DisplayURL(wsURL))

	attempt := 0
	for b.isRunning() {
		status, permanentURL, err := b.dialAndServe(ctx, wsURL, &attempt)
		// A cancelled context (Stop) ends the loop; the top-of-loop isRunning()
		// re-check handles a stop signalled without cancellation.
		if ctx.Err() != nil {
			return
		}
		if errors.Is(err, ErrReplaced) {
			b.logger.Warn("term_bridge_replaced", "worker_id", b.workerID)
			b.giveUp(err)
			return
		}
		if (status != 0 || permanentURL) && b.handlePermanentError(status, permanentURL) {
			b.giveUp(err)
			return
		}
		delay := b.reconnectBackoff[min(attempt, len(b.reconnectBackoff)-1)]
		attempt++
		if b.nextWait != nil {
			delay = b.nextWait()
		}
		timer := time.NewTimer(delay)
		select {
		case <-b.upstreamEnded():
			// The hub may be back soon, but there is nothing to show it.
			timer.Stop()
			b.logger.Info("term_bridge_upstream_ended", "worker_id", b.workerID)
			b.giveUp(ErrUpstreamEnded)
			return
		case <-timer.C:
		case <-ctx.Done():
			timer.Stop()
			return
		}
	}
}

// giveUp stops the bridge from within.
func (b *TermBridge) giveUp(why error) {
	b.setRunning(false)
	if b.gaveUp != nil {
		b.gaveUp(why)
	}
}

// upstreamEnded is closed when the worker's session has ended by itself; nil for a
// worker that does not say.
func (b *TermBridge) upstreamEnded() <-chan struct{} {
	if worker, says := b.worker.(EndingWorker); says {
		return worker.Ended()
	}
	return nil
}

// dialAndServe dials once and, on success, serves the connection until it
// closes. It returns the failed-handshake HTTP status (0 when none), whether
// the URL is permanently malformed, so run can decide on backoff vs. give-up,
// and what ended the attempt. On a successful dial it resets *attempt to 0.
func (b *TermBridge) dialAndServe(
	ctx context.Context, wsURL string, attempt *int,
) (status int, permanentURL bool, err error) {
	b.observer.AttemptStarted()
	defer func() { b.observer.AttemptEnded(err) }()
	dialCtx, cancel := context.WithTimeout(ctx, b.dialTimeout)
	defer cancel()
	conn, resp, err := websocket.Dial(dialCtx, wsURL, b.dialOptions())
	if err != nil {
		if resp != nil {
			status = resp.StatusCode
		}
		permanentURL = isMalformedWSURL(wsURL)
		b.logger.Warn("term_bridge_disconnected", "worker_id", b.workerID, "error", egress.ErrorText(err), "attempt", *attempt)
		// A dial abandoned because the bridge is stopping is not a failure.
		if ctx.Err() != nil {
			err = nil
		}
		return status, permanentURL, err
	}
	*attempt = 0
	conn.SetReadLimit(int64(b.maxWSMessageBytes))
	b.AttachSession()
	b.enqueueHello() // before anything that the worker has to say
	if err := b.observer.Connected(); err != nil {
		_ = conn.CloseNow()
		return 0, false, err
	}
	return 0, false, b.serveConnection(ctx, conn)
}

// dialOptions carries the worker bearer token on the handshake, if one is configured.
func (b *TermBridge) dialOptions() *websocket.DialOptions {
	opts := &websocket.DialOptions{HTTPClient: egress.NamedClient(nil)}
	if b.bearerToken != "" {
		opts.HTTPHeader = http.Header{"Authorization": []string{"Bearer " + b.bearerToken}}
	}
	return opts
}

// isMalformedWSURL reports whether wsURL cannot be a WebSocket URL and so a
// retry can never succeed (mirrors the Python InvalidURI permanent-error path).
func isMalformedWSURL(wsURL string) bool {
	u, err := url.Parse(wsURL)
	if err != nil {
		return true
	}
	return u.Scheme != "ws" && u.Scheme != "wss"
}

// handlePermanentError reports whether a dial failure is permanent (auth
// rejection or malformed URL), stopping the reconnect loop. Port of
// _handle_permanent_error.
func (b *TermBridge) handlePermanentError(status int, permanentURL bool) bool {
	if status == http.StatusUnauthorized || status == http.StatusForbidden || status == http.StatusNotFound {
		b.logger.Error("term_bridge_permanent_error", "worker_id", b.workerID, "status", status)
		b.setRunning(false)
		return true
	}
	if permanentURL {
		b.logger.Error("term_bridge_permanent_error", "worker_id", b.workerID, "reason", "malformed_url")
		b.setRunning(false)
		return true
	}
	return false
}

// serveConnection runs one connection lifetime: offer the resume token, then run
// the send + recv (+ optional heartbeat) goroutines until any of them exits.
// Port of _handle_connection. It returns what ended the connection — the
// first read, write or stream error — or nil when the bridge is stopping or the
// worker's session ended by itself, as the reference's run loop records the
// exception that ended a session and nothing for these.
func (b *TermBridge) serveConnection(ctx context.Context, conn *websocket.Conn) error {
	b.resetConnErr()
	connCtx, cancel := context.WithCancel(ctx)
	defer cancel()
	defer func() { _ = conn.CloseNow() }()

	if token := b.ResumeToken(); token != "" {
		b.enqueue(queuedFrame{control: map[string]any{"type": "resume", "token": token}})
	}

	var wg sync.WaitGroup
	wg.Add(2)
	go func() { defer wg.Done(); b.sendLoop(connCtx, cancel, conn) }()
	go func() { defer wg.Done(); b.recvLoop(connCtx, cancel, conn) }()
	if b.heartbeatInterval > 0 {
		wg.Add(1)
		go func() { defer wg.Done(); b.heartbeatLoop(connCtx, cancel) }()
	}
	if ended := b.upstreamEnded(); ended != nil {
		wg.Add(1)
		go func() { defer wg.Done(); b.endLoop(connCtx, ended) }()
	}
	// A session that does not record its own screen as it changes runs no
	// settle loop at all.
	if b.recordScreens {
		wg.Add(1)
		go func() { defer wg.Done(); b.settleLoop(connCtx, cancel) }()
	}
	wg.Wait()
	if ctx.Err() != nil {
		return nil
	}
	if err := b.connErr(); !errors.Is(err, ErrUpstreamEnded) {
		return err
	}
	return nil
}

// resetConnErr clears the end error for a new connection.
func (b *TermBridge) resetConnErr() {
	b.mu.Lock()
	b.endErr = nil
	b.mu.Unlock()
}

// setConnErr records err as what ended the connection, unless something
// already did: the loop that fails first names the end, and the other loop's
// resulting cancellation does not overwrite it. Only that the worker was replaced
// counts whenever it is read, since a write may have failed for it before.
func (b *TermBridge) setConnErr(err error) {
	b.mu.Lock()
	if b.endErr == nil || errors.Is(err, ErrReplaced) {
		b.endErr = err
	}
	b.mu.Unlock()
}

// connErr is what ended the current connection, or nil.
func (b *TermBridge) connErr() error {
	b.mu.Lock()
	defer b.mu.Unlock()
	return b.endErr
}
