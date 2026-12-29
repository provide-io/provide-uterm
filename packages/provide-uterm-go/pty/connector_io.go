//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package pty

import (
	"context"
	"crypto/md5" //nolint:gosec // non-crypto change-detection hash (matches Python md5)
	"encoding/hex"
	"fmt"
	"os"
	"time"
	"unicode/utf8"

	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/screen"
)

// lastOutputFor is how long a terminal that takes nothing more is still read for what its
// program printed last.
const lastOutputFor = 2 * time.Second

// PollMessages returns a snapshot frame when new output has arrived since the
// last poll, else nil. A hijack ("pause") hides nothing: its holder reads as well.
// Only backpressure ("flow_pause") does, and only until the program has ended. Port of
// PTYConnector.poll_messages.
func (c *PTYConnector) PollMessages() []Frame {
	c.mu.Lock()
	defer c.mu.Unlock()
	if c.master == nil || !c.dirty || c.flowPaused && c.connected {
		return nil
	}
	c.dirty = false
	return []Frame{c.snapshotLocked()}
}

// HandleInput writes keystrokes to the PTY master and returns a snapshot. Who may
// type during a hijack is the hub's to say: what gets here is of its holder. Port
// of PTYConnector.handle_input.
func (c *PTYConnector) HandleInput(ctx context.Context, data string) []Frame {
	_, _ = c.Write([]byte(data)) // a program that has ended is no error here

	c.mu.Lock()
	defer c.mu.Unlock()
	return []Frame{c.snapshotLocked()}
}

// Write types p to the program, without waiting for it to be read.
func (c *PTYConnector) Write(p []byte) (int, error) {
	c.mu.Lock()
	defer c.mu.Unlock()
	if !c.connected || c.master == nil {
		return 0, os.ErrClosed
	}
	return c.keyboard.Write(p)
}

// hasMaster gives the connector the server's end of its program's terminal.
// Caller must hold c.mu.
func (c *PTYConnector) hasMaster(master *os.File) {
	c.master = master
	c.connected = true
	c.keyboard = NewKeyboard(master, c.sessionID, func() {
		// The PTY master flips to EIO/EPIPE the instant the child exits. What it printed
		// before is read first.
		c.mu.Lock()
		read := c.readDone
		c.mu.Unlock()
		if read != nil {
			select {
			case <-read:
			case <-time.After(lastOutputFor):
			}
		}
		c.mu.Lock()
		defer c.mu.Unlock()
		if c.master == master {
			c.connected = false
		}
	})
}

// HandleControl applies hijack pause/resume/step and flow_pause/flow_resume
// backpressure. Port of PTYConnector.handle_control.
func (c *PTYConnector) HandleControl(action string) []Frame {
	c.mu.Lock()
	defer c.mu.Unlock()
	switch action {
	case "pause":
		c.paused = true
	case "resume", "step":
		c.paused = false
	case "flow_pause":
		// Backpressure XOFF: stop surfacing output. Emit nothing.
		c.flowPaused = true
		return nil
	case "flow_resume":
		c.flowPaused = false
		return nil
	}
	return []Frame{c.snapshotLocked()}
}

// GetSnapshot returns a fresh snapshot frame. Port of PTYConnector.get_snapshot.
func (c *PTYConnector) GetSnapshot() Frame {
	c.mu.Lock()
	defer c.mu.Unlock()
	return c.snapshotLocked()
}

// GetAnalysis returns a human-readable analysis string. Port of
// PTYConnector.get_analysis.
func (c *PTYConnector) GetAnalysis() string {
	c.mu.Lock()
	defer c.mu.Unlock()
	return fmt.Sprintf(
		"PTYConnector command=%s connected=%s paused=%s inject=%s cols=%d rows=%d buffer_len=%d",
		screen.PyStrRepr(c.command), pyBool(c.connected), pyBool(c.paused), pyBool(c.inject), c.cols, c.rows,
		utf8.RuneCountInString(c.buffer),
	)
}

func pyBool(b bool) string {
	if b {
		return "True"
	}
	return "False"
}

// SetMode changes the input mode and re-advertises it. Port of
// PTYConnector.set_mode.
func (c *PTYConnector) SetMode(mode string) ([]Frame, error) {
	if _, ok := validModes[mode]; !ok {
		return nil, fmt.Errorf("invalid mode %s: must be one of ['hijack', 'open']", screen.PyStrRepr(mode))
	}
	c.mu.Lock()
	defer c.mu.Unlock()
	c.inputMode = mode
	return []Frame{c.helloLocked(), c.snapshotLocked()}, nil
}

// Clear resets the rendered buffer (leaving the incremental decoder's partial
// sequence intact) and returns a snapshot. Port of PTYConnector.clear.
func (c *PTYConnector) Clear() []Frame {
	c.mu.Lock()
	defer c.mu.Unlock()
	c.buffer = ""
	return []Frame{c.snapshotLocked()}
}

// snapshotLocked builds a snapshot frame. Caller must hold c.mu. Port of
// PTYConnector._snapshot.
func (c *PTYConnector) snapshotLocked() Frame {
	screen := c.buffer
	return Frame{
		"type":               "snapshot",
		"screen":             screen,
		"cursor":             map[string]int{"row": 0, "col": 0},
		"cols":               c.cols,
		"rows":               c.rows,
		"screen_hash":        md5Hex(screen),
		"cursor_at_end":      true,
		"has_trailing_space": false,
		"prompt_detected":    nil,
		"ts":                 nowTS(),
	}
}

// helloLocked builds a worker_hello frame. Caller must hold c.mu. Port of
// PTYConnector._hello.
func (c *PTYConnector) helloLocked() Frame {
	return Frame{"type": "worker_hello", "input_mode": c.inputMode}
}

// md5Hex returns the lowercase hex MD5 of s (non-crypto change-detection hash,
// matching Python's hashlib.md5(screen.encode()).hexdigest()).
func md5Hex(s string) string {
	sum := md5.Sum([]byte(s)) //nolint:gosec // change-detection hash, not security
	return hex.EncodeToString(sum[:])
}
