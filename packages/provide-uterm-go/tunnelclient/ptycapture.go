//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package tunnelclient

import (
	"bytes"
	"io"
	"os"
	"os/exec"
	"sync"
	"syscall"

	"github.com/creack/pty/v2"
	"golang.org/x/term"

	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/ptychild"
)

// makeRaw is term.MakeRaw, swappable in tests: on a real terminal fd the
// tcgetattr/tcsetattr pair does not fail on demand.
var makeRaw = term.MakeRaw

// PTYSource is the read/write side of a terminal the share bridge pumps to and
// from the tunnel. Both SpawnedPty (spawned child PTY) and TtyProxy (local TTY
// in raw mode) satisfy it, so the bridge loop is source-agnostic:
//
//   - Read yields bytes to send to the remote (child output, or local stdin).
//   - Write receives bytes from the remote (child input, or local stdout echo).
type PTYSource interface {
	Read(p []byte) (int, error)
	Write(p []byte) (int, error)
	// HangUp asks a program to end, and says whether there is one. What it shows until then
	// can still be read, and Close follows in any case.
	HangUp() bool
	Close() error
}

// SpawnedPty is a child process running in a freshly-allocated PTY. It is the Go
// port of pty_capture.py's SpawnedPty, backed by the ptychild package. Read/Write target the PTY master; the OS serializes those, and
// Close is guarded for idempotency.
type SpawnedPty struct {
	master *os.File
	cmd    *exec.Cmd
	ended  ptychild.Exit

	mu     sync.Mutex
	closed bool
}

// SpawnPTY spawns command (defaulting to $SHELL, then /bin/sh) in a new PTY.
func SpawnPTY(command []string) (*SpawnedPty, error) {
	if len(command) == 0 {
		shell := os.Getenv("SHELL")
		if shell == "" {
			shell = "/bin/sh"
		}
		command = []string{shell}
	}
	c := exec.Command(command[0], command[1:]...) //nolint:gosec // user-chosen command, by design (== Python execvp)
	master, ended, err := ptychild.Start(c, nil)
	if err != nil {
		return nil, err
	}
	return &SpawnedPty{master: master, cmd: c, ended: ended}, nil
}

// Read reads from the PTY master.
func (s *SpawnedPty) Read(p []byte) (int, error) { return s.master.Read(p) }

// Write writes to the PTY master (delivered to the child's stdin).
func (s *SpawnedPty) Write(p []byte) (int, error) { return s.master.Write(p) }

// HangUp tells the program that its terminal goes away, as closing a window does.
func (s *SpawnedPty) HangUp() bool {
	// Signalling a program that already exited is harmless.
	_ = s.cmd.Process.Signal(syscall.SIGHUP)
	return true
}

// Closed reports whether Close has run.
func (s *SpawnedPty) Closed() bool {
	s.mu.Lock()
	defer s.mu.Unlock()
	return s.closed
}

// Resize sets the PTY window size. It is a no-op once closed.
func (s *SpawnedPty) Resize(cols, rows int) error {
	s.mu.Lock()
	defer s.mu.Unlock()
	if s.closed {
		return nil
	}
	return pty.Setsize(s.master, &pty.Winsize{Rows: uint16(rows), Cols: uint16(cols)}) //nolint:gosec // sizes fit uint16
}

// TermSize returns the current (cols, rows), falling back to (80, 24).
func (s *SpawnedPty) TermSize() (cols, rows int) {
	ws, err := pty.GetsizeFull(s.master)
	if err != nil || ws.Cols == 0 || ws.Rows == 0 {
		return 80, 24
	}
	return int(ws.Cols), int(ws.Rows)
}

// Close closes the master, stops the program if still running and waits
// for ptychild to reap it. Repeated calls have no effect.
func (s *SpawnedPty) Close() error {
	s.mu.Lock()
	if s.closed {
		s.mu.Unlock()
		return nil
	}
	s.closed = true
	s.mu.Unlock()

	_ = s.master.Close()
	if s.cmd.Process != nil {
		_ = s.cmd.Process.Kill()
		_ = s.ended.Wait() // Reap even when the child exited unsuccessfully.
	}
	return nil
}

// TtyProxy puts the local TTY (stdin) into raw mode and proxies it. It is the Go
// port of pty_capture.py's TtyProxy, using golang.org/x/term for raw mode and
// size queries. Read yields local keystrokes, and Ctrl+C ends it; Write echoes remote bytes to
// stdout. Close restores the saved terminal state.
type TtyProxy struct {
	in  *os.File
	out *os.File

	mu       sync.Mutex
	oldState *term.State
	active   bool

	ended bool // the reader's: Ctrl+C was typed
}

// NewTtyProxy builds a proxy over os.Stdin/os.Stdout.
func NewTtyProxy() *TtyProxy {
	return &TtyProxy{in: os.Stdin, out: os.Stdout}
}

// Active reports whether the TTY is currently in raw mode.
func (t *TtyProxy) Active() bool {
	t.mu.Lock()
	defer t.mu.Unlock()
	return t.active
}

// Start enters raw mode on stdin and returns the current (cols, rows). It errors
// if stdin is not a terminal, mirroring Python's OSError("stdin is not a TTY").
func (t *TtyProxy) Start() (cols, rows int, err error) {
	fd := int(t.in.Fd())
	if !term.IsTerminal(fd) {
		return 0, 0, os.ErrInvalid
	}
	state, err := makeRaw(fd)
	if err != nil {
		return 0, 0, err
	}
	t.mu.Lock()
	t.oldState = state
	t.active = true
	t.mu.Unlock()
	cols, rows = t.TermSize()
	return cols, rows, nil
}

// ctrlC is what the key sends in raw mode, where nobody else acts on it.
const ctrlC = 0x03

// Read reads local keystrokes from stdin, up to Ctrl+C: that ends it, and nothing after
// it is read.
func (t *TtyProxy) Read(p []byte) (int, error) {
	if t.ended {
		return 0, io.EOF
	}
	n, err := t.in.Read(p)
	if typed := bytes.IndexByte(p[:n], ctrlC); typed >= 0 {
		t.ended = true
		return typed, io.EOF
	}
	return n, err
}

// Write echoes remote bytes to local stdout.
func (t *TtyProxy) Write(p []byte) (int, error) { return t.out.Write(p) }

// HangUp has nobody to ask: it is somebody here who types.
func (t *TtyProxy) HangUp() bool { return false }

// TermSize returns the local TTY (cols, rows), falling back to (80, 24).
func (t *TtyProxy) TermSize() (cols, rows int) {
	w, h, err := term.GetSize(int(t.in.Fd()))
	if err != nil || w == 0 || h == 0 {
		return 80, 24
	}
	return w, h
}

// Close restores the saved terminal state. Safe to call when not active.
func (t *TtyProxy) Close() error {
	t.mu.Lock()
	defer t.mu.Unlock()
	if !t.active {
		return nil
	}
	t.active = false
	if t.oldState != nil {
		return term.Restore(int(t.in.Fd()), t.oldState)
	}
	return nil
}
