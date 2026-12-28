//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

// Package termsession combines a transport with the terminal emulator to
// provide ready-to-use Session-protocol objects. Port of
// provide.uterm.transport_session, telnet_session, and ws_session.
package termsession

import (
	"context"
	"errors"
	"runtime/pprof"
	"strings"
	"sync"
	"time"

	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/controlchannel"
	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/emulator"
	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/screen"
	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/session"
	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/transports"
)

// SendEncoding selects the codec Send uses for outgoing strings.
type SendEncoding string

// Send encodings.
const (
	// EncodingUTF8 sends the string's UTF-8 bytes (the default).
	EncodingUTF8 SendEncoding = "utf-8"
	// EncodingCP437 encodes to CP437 with '?' replacement — the high-byte /
	// ANSI convention BBS servers expect on the wire.
	EncodingCP437 SendEncoding = "cp437"
)

// WatchFunc receives each raw byte chunk read from the wire, IAC-stripped
// and ANSI/CP437-intact, BEFORE the emulator consumes it, with an empty state
// map. After a Resize it is called once more with raw nil and state
// {"resized": true, "cols": c, "rows": r}: the screen changed without any
// bytes, and a watcher that serves viewers repaints them. Callbacks must not
// block.
type WatchFunc func(state map[string]any, raw []byte)

// ControlFrameFunc receives one parsed inline control-frame payload (e.g.
// {"type": "render_speed", "cps": 2400}). Only ever invoked when the session
// was constructed with Options.ControlFrames; callbacks must not block.
type ControlFrameFunc func(payload map[string]any)

// TransportSession owns the background reader loop, the screen-change
// sequence counter, the raw-byte watcher fan-out, and the connect/close
// lifecycle over any transports.ConnectionTransport plus a TerminalEmulator.
// It satisfies session.Session, session.ExpectSession, and
// session.ConnectionChecker.
type TransportSession struct {
	transport       transports.ConnectionTransport
	cols, rows      int
	sendEncoding    SendEncoding
	receiveEncoding emulator.Encoding
	// connectTransport is the single transport-specific hook (the Python
	// _connect_transport override point).
	connectTransport func(ctx context.Context) error

	emu *emulator.TerminalEmulator

	// step is held while the watchers and then the screen are given what was read. It
	// comes before mu.
	step sync.Mutex

	mu        sync.Mutex
	connected bool
	closeInfo *transports.TransportClose
	changeSeq int
	updateCh  chan struct{}
	watchers  []WatchFunc
	finishers []func()

	// controlDecoder is nil unless Options.ControlFrames was set — DLE/STX
	// parsing is opt-in. Off by default: every byte from the wire (even one
	// that happens to start with the control-frame magic bytes) goes
	// straight to the emulator/watchers unmodified, exactly as it always has.
	controlDecoder  *controlchannel.Decoder
	controlWatchers []ControlFrameFunc

	readerDone chan struct{}
	readerStop context.CancelFunc
}

// Options configure a TransportSession.
type Options struct {
	// Cols/Rows default to 80×25.
	Cols, Rows int
	// SendEncoding defaults to EncodingUTF8.
	SendEncoding SendEncoding
	// ReceiveEncoding is the codec the emulator decodes the wire with, the
	// Python TransportSession's receive_encoding. The zero value is CP437, its
	// default.
	ReceiveEncoding emulator.Encoding
	// ControlFrames enables inline DLE/STX control-frame parsing. When true,
	// a server-emitted control frame (e.g. a "render_speed" event) is parsed
	// out and routed to AddControlFrameWatch callbacks instead of appearing
	// as literal text on the rendered screen. Off by default.
	ControlFrames bool
}

// New wraps transport with terminal emulation. connect is the
// transport-specific dial hook invoked by Connect.
func New(transport transports.ConnectionTransport, connect func(ctx context.Context) error, opts Options) *TransportSession {
	if opts.Cols <= 0 {
		opts.Cols = 80
	}
	if opts.Rows <= 0 {
		opts.Rows = 25
	}
	if opts.SendEncoding == "" {
		opts.SendEncoding = EncodingUTF8
	}
	s := &TransportSession{
		transport:        transport,
		cols:             opts.Cols,
		rows:             opts.Rows,
		sendEncoding:     opts.SendEncoding,
		receiveEncoding:  opts.ReceiveEncoding,
		connectTransport: connect,
		emu:              emulator.NewWithEncoding(opts.Cols, opts.Rows, "", opts.ReceiveEncoding),
		updateCh:         make(chan struct{}),
	}
	if opts.ControlFrames {
		s.controlDecoder = controlchannel.NewDecoder(controlchannel.DecoderOptions{})
	}
	return s
}

// Connect opens the transport connection and starts the background reader.
func (s *TransportSession) Connect(ctx context.Context) error {
	if err := s.connectTransport(ctx); err != nil {
		return err
	}
	readerCtx, cancel := context.WithCancel(context.Background())
	s.mu.Lock()
	s.closeInfo = nil
	s.connected = true
	s.readerStop = cancel
	s.readerDone = make(chan struct{})
	done := s.readerDone
	s.mu.Unlock()
	// Inherit diagnostic labels without keeping the caller's request context alive.
	pprof.Do(ctx, pprof.Labels("uterm.operation", "terminal.reader"), func(context.Context) {
		go s.readerLoop(readerCtx, done)
	})
	return nil
}

// Close stops the background reader and closes the connection. When the
// transport has not already reported how the connection ended, the close is
// recorded as this side's own ("local", detail "closed by client").
func (s *TransportSession) Close(ctx context.Context) error {
	s.mu.Lock()
	if s.closeInfo == nil {
		s.closeInfo = &transports.TransportClose{Initiator: transports.CloseLocal, Detail: "closed by client"}
	}
	s.connected = false
	stop, done := s.readerStop, s.readerDone
	s.readerStop = nil
	s.mu.Unlock()
	if stop != nil {
		stop()
		<-done
	}
	return s.transport.Disconnect(ctx)
}

// Snapshot returns the current emulated screen state.
func (s *TransportSession) Snapshot() session.Snapshot {
	s.mu.Lock()
	defer s.mu.Unlock()
	return s.emu.GetSnapshot()
}

// ANSIScreen returns the current screen as ANSI-styled text (with SGR
// colors) for live renderers — Snapshot returns plain text only.
func (s *TransportSession) ANSIScreen() string {
	s.mu.Lock()
	defer s.mu.Unlock()
	return s.emu.ANSIScreen()
}

// Send writes a string to the server, encoded with the configured codec
// (unrepresentable characters never raise: CP437 replaces with '?').
func (s *TransportSession) Send(ctx context.Context, data string) error {
	var payload []byte
	if s.sendEncoding == EncodingCP437 {
		payload = screen.EncodeCP437(data)
	} else {
		payload = []byte(data)
	}
	return s.transport.Send(ctx, payload)
}

// SendExpect sends keys and waits for expected terminal output.
func (s *TransportSession) SendExpect(ctx context.Context, keys string, opts session.ExpectOptions) (session.ExpectResult, error) {
	return session.SendAndExpect(ctx, s, keys, opts)
}

// WaitForUpdate blocks until new bytes arrive from the server or the timeout
// elapses.
func (s *TransportSession) WaitForUpdate(ctx context.Context, timeout time.Duration) (bool, error) {
	s.mu.Lock()
	ch := s.updateCh
	s.mu.Unlock()
	timer := time.NewTimer(timeout)
	defer timer.Stop()
	select {
	case <-ch:
		return true, nil
	case <-timer.C:
		return false, nil
	case <-ctx.Done():
		return false, ctx.Err()
	}
}

// IsConnected reports whether the session is connected.
func (s *TransportSession) IsConnected() bool {
	s.mu.Lock()
	defer s.mu.Unlock()
	return s.connected
}

// Done is closed when the connection has ended, by whichever side, and the watchers
// have been given all that came before. It is nil before the first Connect.
func (s *TransportSession) Done() <-chan struct{} {
	s.mu.Lock()
	defer s.mu.Unlock()
	return s.readerDone
}

// CloseInfo returns how the connection ended, or nil while it has not. It is
// set by the reader from the transport's *transports.TransportClosedError (an
// untyped error becomes an "unknown" close carrying the error as detail), or
// by Close when this side closes before the transport reports one. Connect
// resets it. Port of Python's TransportSession.close_info.
func (s *TransportSession) CloseInfo() *transports.TransportClose {
	s.mu.Lock()
	defer s.mu.Unlock()
	if s.closeInfo == nil {
		return nil
	}
	tc := *s.closeInfo
	return &tc
}

// closeFromReadError describes the error that ended the reader.
func closeFromReadError(err error) transports.TransportClose {
	var closedErr *transports.TransportClosedError
	if errors.As(err, &closedErr) {
		return closedErr.Close
	}
	return transports.CloseFromError(err, transports.CloseUnknown)
}

// ScreenChangeSeq returns a monotonic counter that increments on each screen
// update. Capture it before sending input, then pass it to
// WaitForScreenChange to avoid reading stale screen data.
func (s *TransportSession) ScreenChangeSeq() int {
	s.mu.Lock()
	defer s.mu.Unlock()
	return s.changeSeq
}

// UpdateSeq is an alias for ScreenChangeSeq, kept for parity with the Python
// port (TransportSession.update_seq = screen_change_seq — "used by some
// callers").
func (s *TransportSession) UpdateSeq() int {
	return s.ScreenChangeSeq()
}

// WaitForScreenChange blocks until the screen updates beyond since (pass a
// negative since to wait for any next update — the Go convention for the
// Python port's since=None "wait for any change" case, chosen because
// WaitForScreenChange is part of the shared session.Session interface with
// multiple implementers; an int keeps the interface simple across all of
// them without introducing a pointer/optional-int type everywhere), or the
// timeout elapses.
func (s *TransportSession) WaitForScreenChange(ctx context.Context, timeout time.Duration, since int) (bool, error) {
	deadline := time.Now().Add(timeout)
	for {
		s.mu.Lock()
		seq := s.changeSeq
		ch := s.updateCh
		s.mu.Unlock()
		if since >= 0 && seq > since {
			return true, nil
		}
		remaining := time.Until(deadline)
		if remaining <= 0 {
			return false, nil
		}
		timer := time.NewTimer(remaining)
		select {
		case <-ch:
			timer.Stop()
			if since < 0 {
				return true, nil
			}
		case <-timer.C:
			s.mu.Lock()
			changed := s.changeSeq > max(since, 0)
			s.mu.Unlock()
			return changed, nil
		case <-ctx.Done():
			timer.Stop()
			return false, ctx.Err()
		}
	}
}

// AddWatch registers a callback fired with each raw byte chunk read from the
// wire — the supported tap for raw terminal bytes (ANSI SGR and CP437 high
// bytes intact, before the emulator absorbs them).
func (s *TransportSession) AddWatch(callback WatchFunc) {
	s.mu.Lock()
	defer s.mu.Unlock()
	s.watchers = append(s.watchers, callback)
}

// AddTextWatch forwards complete characters as UTF-8 and reports resize events.
// A partial character at the end is replaced without adding bytes to raw records.
func (s *TransportSession) AddTextWatch(callback WatchFunc) {
	decode := s.receiveEncoding.Decode
	s.mu.Lock()
	defer s.mu.Unlock()
	if s.receiveEncoding == emulator.UTF8 {
		decoder := new(screen.UTF8Decoder)
		decode = decoder.Decode
		s.finishers = append(s.finishers, func() {
			if tail := decoder.End(); tail != "" {
				callback(map[string]any{}, []byte(tail))
			}
		})
	}
	s.watchers = append(s.watchers, func(state map[string]any, raw []byte) {
		if raw == nil {
			callback(state, nil)
			return
		}
		if text := decode(raw); text != "" {
			callback(state, []byte(text))
		}
	})
}

func (s *TransportSession) finishOutput() {
	s.mu.Lock()
	finishers := append([]func(){}, s.finishers...)
	s.mu.Unlock()
	for _, finish := range finishers {
		func() {
			defer func() { _ = recover() }() // As for an ordinary read.
			finish()
		}()
	}
	s.mu.Lock()
	defer s.mu.Unlock()
	if s.emu.Finish() {
		s.changeSeq++
		close(s.updateCh)
		s.updateCh = make(chan struct{})
	}
}

// AddControlFrameWatch registers a callback fired with each inline control
// frame's parsed payload. Only invoked when the session was constructed with
// Options.ControlFrames; a harmless no-op registration otherwise (the
// decoder is never engaged, so nothing will ever call it).
func (s *TransportSession) AddControlFrameWatch(callback ControlFrameFunc) {
	s.mu.Lock()
	defer s.mu.Unlock()
	s.controlWatchers = append(s.controlWatchers, callback)
}

// Emulator exposes the underlying terminal emulator. A Resize replaces it, so
// fetch it again rather than holding on to it. Nothing guards it against the
// reader of a connected session: draw through Paint and read through Snapshot
// or ANSIScreen.
func (s *TransportSession) Emulator() *emulator.TerminalEmulator {
	s.mu.Lock()
	defer s.mu.Unlock()
	return s.emu
}

// Paint draws data on the session's own screen, in step with the reader's
// output. Nothing goes upstream, and waiters and watchers do not hear of it.
func (s *TransportSession) Paint(data []byte) {
	s.mu.Lock()
	defer s.mu.Unlock()
	s.emu.Process(data)
}

// Decoder returns what makes text of the output that a watcher is given, read after
// read, as the screen does. Bytes of a character that is not complete yet wait for the
// next read.
func (s *TransportSession) Decoder() func(raw []byte) string {
	return s.receiveEncoding.Decoder()
}

// Resize puts the screen at cols x rows, redrawn from redraw: the output that
// drew the current screen (for a capture session, everything since the last
// full clear). Not emulator.Resize: what a program drew for the real size and
// the old one clipped is gone from the old screen, so the screen is rebuilt
// from the output instead, as the Python CaptureConnector does. A size equal
// to the current one, or not positive, changes nothing. Watchers then hear
// about it with raw nil (see WatchFunc).
func (s *TransportSession) Resize(cols, rows int, redraw []byte) {
	s.mu.Lock()
	if cols <= 0 || rows <= 0 || (cols == s.cols && rows == s.rows) {
		s.mu.Unlock()
		return
	}
	s.cols, s.rows = cols, rows
	s.emu = emulator.NewWithEncoding(cols, rows, "", s.receiveEncoding)
	s.emu.Process(redraw)
	s.changeSeq++
	close(s.updateCh)
	s.updateCh = make(chan struct{})
	watchers := make([]WatchFunc, len(s.watchers))
	copy(watchers, s.watchers)
	s.mu.Unlock()
	for _, cb := range watchers {
		func() {
			defer func() { _ = recover() }() // watcher panics must not kill the caller
			cb(map[string]any{"resized": true, "cols": cols, "rows": rows}, nil)
		}()
	}
}

// readerLoop reads from the transport (IAC-stripped) and feeds the emulator,
// fanning raw chunks to watchers first so they see wire content rather than
// the decoded display.
func (s *TransportSession) readerLoop(ctx context.Context, done chan<- struct{}) {
	defer close(done)
	for {
		// Close flips connected before cancelling; a cancelled ctx also
		// surfaces as a Receive error on the real transports.
		s.mu.Lock()
		connected := s.connected
		s.mu.Unlock()
		if !connected {
			return
		}
		data, err := s.transport.Receive(ctx, 4096, 500*time.Millisecond)
		if err != nil {
			s.InStep(s.finishOutput)
			s.mu.Lock()
			// A Receive error caused by Close (which flips connected first)
			// is our own close, already recorded there.
			if s.connected {
				tc := closeFromReadError(err)
				s.closeInfo = &tc
			}
			s.connected = false
			s.mu.Unlock()
			return
		}
		if len(data) == 0 {
			continue
		}
		if s.controlDecoder != nil {
			var ok bool
			data, ok = s.splitControlFrames(data)
			if !ok {
				continue
			}
		}
		s.InStep(func() { s.take(data) })
	}
}

// InStep calls do while the screen shows all that the watchers were given and nothing
// else. do must not wait for the reader; a watcher is called in step already.
func (s *TransportSession) InStep(do func()) {
	s.step.Lock()
	defer s.step.Unlock()
	do()
}

// take gives data to the watchers and to the screen.
func (s *TransportSession) take(data []byte) {
	s.mu.Lock()
	watchers := make([]WatchFunc, len(s.watchers))
	copy(watchers, s.watchers)
	s.mu.Unlock()
	for _, cb := range watchers {
		func() {
			defer func() { _ = recover() }() // watcher panics must not kill the reader
			cb(map[string]any{}, data)
		}()
	}
	s.mu.Lock()
	defer s.mu.Unlock()
	s.emu.Process(data)
	s.changeSeq++
	close(s.updateCh)
	s.updateCh = make(chan struct{})
}

// splitControlFrames separates terminal bytes and inline control frames. The
// frame decoder counts UTF-8 bytes, so it can buffer a split frame unchanged.
// A terminal character may also span reads. Leave its bytes for the streaming
// decoders of the screen and text watchers, keeping the raw tap byte-exact.
func (s *TransportSession) splitControlFrames(data []byte) (out []byte, ok bool) {
	var wire string
	if s.receiveEncoding == emulator.UTF8 {
		wire = string(data)
	} else {
		wire = s.receiveEncoding.Decode(data)
	}
	chunks, err := s.controlDecoder.Feed(wire)
	if err != nil {
		// A malformed control-frame stream is treated like any other
		// unusable read: skip this round rather than kill the reader.
		return nil, false
	}
	var text strings.Builder
	s.mu.Lock()
	controlWatchers := make([]ControlFrameFunc, len(s.controlWatchers))
	copy(controlWatchers, s.controlWatchers)
	s.mu.Unlock()
	for _, chunk := range chunks {
		switch c := chunk.(type) {
		case controlchannel.DataChunk:
			text.WriteString(c.Data)
		case controlchannel.ControlChunk:
			for _, cb := range controlWatchers {
				func() {
					defer func() { _ = recover() }() // watcher panics must not kill the reader
					cb(c.Control)
				}()
			}
		}
	}
	if text.Len() == 0 {
		return nil, false
	}
	return s.receiveEncoding.Encode(text.String()), true
}
