//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package connectors

import (
	"context"
	"fmt"
	"io"
	"os"
	"os/exec"
	"sync"
	"syscall"
	"time"

	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/processgroup"
	uptty "github.com/provide-io/provide-uterm/packages/provide-uterm-go/pty"
	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/ptychild"
	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/transports"
)

// PTYTransport spawns a local command in a freshly-allocated pseudo-terminal and
// exposes it as a transports.ConnectionTransport, so the shell connector can
// reuse the same TransportSession machinery as the network connectors. It is
// backed by the ptychild package and follows the channel-based Receive design
// of SSHTransport so a parked reader never leaks on Disconnect.
//
// Deviation from Python: its ShellSessionConnector is an in-memory reference.
// This transport is the Go mechanism that makes the shell connector a real local
// terminal. The pty connector uses it with a spawn of its own.
type PTYTransport struct {
	command   []string
	sessionID string    // names the session in the log
	spawn     spawnFunc // nil runs command

	mu      sync.Mutex
	master  io.ReadWriteCloser
	stop    func()
	rxCh    chan []byte
	closed  chan struct{} // closed by readLoop when the PTY ends
	quit    chan struct{} // closed by Disconnect to unblock a parked readLoop
	remnant []byte
}

// spawnFunc starts a program in a terminal of that size. It returns the program's
// end of the terminal, whose reads fail when the program has ended, and what ends
// it.
type spawnFunc func(ctx context.Context, cols, rows int) (master io.ReadWriteCloser, stop func(), err error)

var _ transports.ConnectionTransport = (*PTYTransport)(nil)

// NewPTYTransport returns an unconnected PTY transport that will spawn command
// on Connect. An empty command defaults to $SHELL, then /bin/sh.
func NewPTYTransport(command []string) *PTYTransport {
	return &PTYTransport{command: append([]string(nil), command...)}
}

// resolveCommand returns the argv to spawn, applying the $SHELL/​/bin/sh default.
func (t *PTYTransport) resolveCommand() []string {
	if len(t.command) > 0 {
		return t.command
	}
	shell := os.Getenv("SHELL")
	if shell == "" {
		shell = "/bin/sh"
	}
	return []string{shell}
}

// Connect spawns the command in a new PTY and starts the reader. host/port are
// ignored (there is no network peer); opts.Cols/Rows size the PTY.
func (t *PTYTransport) Connect(ctx context.Context, _ string, _ int, opts transports.ConnectOptions) error {
	cols, rows := opts.Cols, opts.Rows
	if cols <= 0 {
		cols = transports.DefaultCols
	}
	if rows <= 0 {
		rows = transports.DefaultRows
	}
	spawn := t.spawn
	if spawn == nil {
		spawn = t.spawnCommand
	}
	master, stop, err := spawn(ctx, cols, rows)
	if err != nil {
		return fmt.Errorf("pty start: %w", err)
	}

	t.mu.Lock()
	t.master = master
	t.stop = stop
	t.rxCh = make(chan []byte)
	t.closed = make(chan struct{})
	t.quit = make(chan struct{})
	t.remnant = nil
	rxCh, closed, quit := t.rxCh, t.closed, t.quit
	t.mu.Unlock()

	go t.readLoop(master, rxCh, closed, quit)
	return nil
}

// spawnCommand runs the transport's command as this process's own user.
func (t *PTYTransport) spawnCommand(_ context.Context, cols, rows int) (io.ReadWriteCloser, func(), error) {
	argv := t.resolveCommand()
	c := exec.Command(argv[0], argv[1:]...) //nolint:gosec // operator-chosen command, by design
	c.Env = uptty.Environment{}.Of(os.Environ())
	master, err := ptychild.Start(c, func(terminal *os.File) error {
		return ptychild.Size(terminal, cols, rows)
	})
	if err != nil {
		return nil, nil, err
	}
	return programTerminal{master, uptty.NewKeyboard(master, t.sessionID, nil)}, func() {
		// Not reaped, the child keeps its number, so the signal cannot stray. It
		// leads its session, so the group is its own.
		_ = processgroup.Signal(c.Process.Pid, syscall.SIGKILL)
		_ = c.Process.Kill()
		_ = c.Wait()
		processgroup.KillTheRest(c.Process.Pid)
	}, nil
}

// readLoop pumps PTY master output into rxCh until EOF/error or Disconnect.
func (t *PTYTransport) readLoop(master io.Reader, rxCh chan []byte, closed, quit chan struct{}) {
	defer close(closed)
	buf := make([]byte, 32*1024)
	for {
		n, err := master.Read(buf)
		if n > 0 {
			chunk := make([]byte, n)
			copy(chunk, buf[:n])
			select {
			case rxCh <- chunk:
			case <-quit:
				return
			}
		}
		if err != nil {
			return
		}
	}
}

// Disconnect closes the PTY master and ends the program. Idempotent.
func (t *PTYTransport) Disconnect(_ context.Context) error {
	t.mu.Lock()
	master := t.master
	stop := t.stop
	quit := t.quit
	t.master = nil
	t.stop = nil
	t.quit = nil
	t.mu.Unlock()

	if quit != nil {
		close(quit)
	}
	if master != nil {
		_ = master.Close()
	}
	if stop != nil {
		stop()
	}
	return nil
}

// Send writes data to the PTY master (delivered to the child's stdin).
func (t *PTYTransport) Send(ctx context.Context, data []byte) error {
	t.mu.Lock()
	master := t.master
	t.mu.Unlock()
	if master == nil {
		return fmt.Errorf("%w: pty send", transports.ErrNotConnected)
	}
	if _, err := master.Write(data); err != nil {
		_ = t.Disconnect(ctx)
		return fmt.Errorf("pty send failed: %w", err)
	}
	return nil
}

// Receive returns up to maxBytes from the PTY, an empty slice on timeout, or
// a *transports.TransportClosedError (errors.Is ErrConnectionClosed; remote,
// reason "child exited") when the child exits and its output drains.
func (t *PTYTransport) Receive(ctx context.Context, maxBytes int, timeout time.Duration) ([]byte, error) {
	t.mu.Lock()
	rxCh := t.rxCh
	closed := t.closed
	if rxCh == nil {
		t.mu.Unlock()
		return nil, fmt.Errorf("%w: pty receive", transports.ErrNotConnected)
	}
	if len(t.remnant) > 0 {
		out := t.takeRemnantLocked(maxBytes)
		t.mu.Unlock()
		return out, nil
	}
	t.mu.Unlock()

	timer := time.NewTimer(timeout)
	defer timer.Stop()
	select {
	case msg := <-rxCh:
		t.mu.Lock()
		out := t.stashAndTakeLocked(msg, maxBytes)
		t.mu.Unlock()
		return out, nil
	case <-timer.C:
		return []byte{}, nil
	case <-closed:
		_ = t.Disconnect(ctx)
		// The child exiting is the far end of the terminal closing it.
		return nil, &transports.TransportClosedError{
			Message: "connection closed",
			Close:   transports.TransportClose{Initiator: transports.CloseRemote, Reason: "child exited"},
		}
	case <-ctx.Done():
		return nil, ctx.Err()
	}
}

// stashAndTakeLocked returns up to maxBytes of msg, stashing any overflow.
func (t *PTYTransport) stashAndTakeLocked(msg []byte, maxBytes int) []byte {
	if maxBytes <= 0 || len(msg) <= maxBytes {
		return msg
	}
	out := make([]byte, maxBytes)
	copy(out, msg[:maxBytes])
	t.remnant = append(t.remnant, msg[maxBytes:]...)
	return out
}

// takeRemnantLocked returns up to maxBytes from the stashed remnant.
func (t *PTYTransport) takeRemnantLocked(maxBytes int) []byte {
	if maxBytes <= 0 || len(t.remnant) <= maxBytes {
		out := t.remnant
		t.remnant = nil
		return out
	}
	out := make([]byte, maxBytes)
	copy(out, t.remnant[:maxBytes])
	t.remnant = t.remnant[maxBytes:]
	return out
}

// IsConnected reports whether the PTY master is open.
func (t *PTYTransport) IsConnected() bool {
	t.mu.Lock()
	defer t.mu.Unlock()
	return t.master != nil
}
