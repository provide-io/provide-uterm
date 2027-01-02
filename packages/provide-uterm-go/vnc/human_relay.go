//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package vnc

import (
	"context"
	"io"
	"time"

	"github.com/coder/websocket"

	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/internal/diagnostics"
	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/withdrawal"
	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/wsalive"
)

// HumanConsole is the connection to a console that a person sees and drives. What is
// read and written are the bytes of RFB, in pieces of any length.
type HumanConsole interface {
	io.ReadWriter
	// CloseWrite says that nothing more comes; the console may still draw.
	CloseWrite() error
	// Close ends the connection, and whatever Read or Write waits for.
	Close() error
}

// wsReader reads the messages of a WebSocket as one stream, and holds none of them.
type wsReader struct {
	ctx     context.Context
	conn    *websocket.Conn
	message io.Reader
}

func (r *wsReader) Read(p []byte) (int, error) {
	for {
		if r.message == nil {
			_, message, err := wsalive.Usual().Reader(r.ctx, r.conn)
			if err != nil {
				return 0, err
			}
			r.message = message
		}
		n, err := r.message.Read(p)
		if err == io.EOF {
			r.message, err = nil, nil
		}
		if n > 0 || err != nil {
			return n, err
		}
	}
}

// pictureChunk is the most that is passed on to a viewer in one message.
const pictureChunk = 65536

// showPictures passes what the console shows on to the viewer.
func showPictures(ctx context.Context, viewer *websocket.Conn, console io.Reader) error {
	picture := make([]byte, pictureChunk)
	for {
		n, err := console.Read(picture)
		if n > 0 {
			if err := viewer.Write(ctx, websocket.MessageBinary, picture[:n]); err != nil {
				return err
			}
		}
		if err != nil {
			return err
		}
	}
}

// relayGrace is how long a relay that is over waits for each of its two ends.
const relayGrace = time.Second

// ServeHumanRelay relays between the viewer's WebSocket c and console until ctx is
// over, and closes both. policy is asked for each key, click and paste; what it
// refuses, or all of them if it is nil, is dropped. Once over is closed the session is
// no more, and the viewer is told so, as they are told why once their right has ended.
func ServeHumanRelay(ctx context.Context, c *websocket.Conn, over <-chan struct{}, right *withdrawal.Visit, console HumanConsole, policy PolicyEngine, sessionID, leaseID, principalID, principalRole string) {
	// Force close on exit to prevent leaks
	defer func() { _ = c.Close(websocket.StatusInternalError, "handler exited") }()
	// The console's connection outlasts the viewer's, for what is let go of then.
	defer func() { _ = console.Close() }()
	c.SetReadLimit(-1) // no message is held; what is too long is dropped as it comes

	viewing, stopViewing := context.WithCancel(ctx)
	defer stopViewing()

	pictures, inputs, ended := make(chan error, 1), make(chan error, 1), make(chan struct{})
	go func() {
		defer close(ended)
		pictures <- showPictures(viewing, c, console)
		_, _ = io.Copy(io.Discard, console)
	}()
	input := &relayInput{dst: console, mayInject: func() bool {
		return !isOver(over) && right.End() == nil && policy != nil && policy.CanInject(sessionID, leaseID, principalID, principalRole) == nil
	}}
	go func() { inputs <- input.run(&wsReader{ctx: viewing, conn: c}) }()

	// Once either pump is over, so is the other.
	code, why := websocket.StatusNormalClosure, "eof"
	var err error
	select {
	case err = <-inputs:
		inputs <- nil
	case err = <-pictures:
	case <-over:
		why = "session ended"
	case <-right.Ended():
		end := right.End()
		code, why = websocket.StatusCode(end.Code), end.Reason
	}
	// First the word of it, for that is lost with the connection.
	told := make(chan struct{})
	go func() {
		defer close(told)
		_ = c.Close(code, why)
	}()
	select {
	case <-told:
	case <-time.After(relayGrace):
	}
	stopViewing()
	late := time.After(relayGrace)
	select {
	case stopped := <-inputs:
		_ = stopped // The first pump to finish already determined the close reason.
		// What it was sent last is not to be lost: the console may finish drawing, to
		// nobody, and closes too.
		_ = console.CloseWrite()
		select {
		case <-ended:
		case <-late:
		}
	case <-late: // It hangs in a write: nothing more gets through.
	}
	if err != nil && err != io.EOF {
		diagnostics.GetLogger(ctx, "provide.uterm.vnc").Error("human_relay_error")
	}
}

// isOver reports whether the session is no more.
func isOver(over <-chan struct{}) bool {
	select {
	case <-over:
		return true
	default:
		return false
	}
}
