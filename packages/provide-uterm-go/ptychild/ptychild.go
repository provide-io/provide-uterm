//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

// Package ptychild starts programs on a terminal of their own.
package ptychild

import (
	"math"
	"os"
	"os/exec"
	"syscall"

	"github.com/creack/pty/v2"
	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/processgroup"
)

// open is pty.Open, as a variable only so a test can fail it.
var open = pty.Open

// Size sets the size of terminal: as many columns and rows as a terminal can say
// that it has.
func Size(terminal *os.File, cols, rows int) error {
	return pty.Setsize(terminal, &pty.Winsize{Rows: cells(rows), Cols: cells(cols)})
}

func cells(n int) uint16 {
	return uint16(min(max(n, 0), math.MaxUint16))
}

// Exit is the single result of reaping a child. Receive it once, either
// directly in a select or by calling Wait.
type Exit <-chan error

// Wait blocks until the child is reaped and returns its exit error.
func (e Exit) Wait() error { return <-e }

// Start starts c as the leader of a session on a new terminal, and returns the
// caller's end of that. Reading it fails when the program has ended and nobody
// else has the terminal open.
//
// prepare, if any, sets up the terminal from the program's end. It runs before the
// program does: macOS discards what a program that has already ended wrote when
// the terminal's attributes are set after that.
//
// Start owns the wait. The result channel receives the exit error once, even
// if the caller is still draining the terminal. On Linux and macOS the
// original process group is stopped when the leader exits.
func Start(c *exec.Cmd, prepare func(terminal *os.File) error) (*os.File, Exit, error) {
	master, slave, err := open()
	if err != nil {
		return nil, nil, err
	}
	if prepare != nil {
		err = prepare(slave)
	}
	if err == nil {
		c.Stdin, c.Stdout, c.Stderr = slave, slave, slave
		leadSession(c)
		err = c.Start()
	}
	if err != nil {
		_ = master.Close()
		_ = slave.Close()
		return nil, nil, err
	}
	done := make(chan error, 1)
	go func() {
		// macOS may drop the program's last output when it is not read within 0.6 s
		// of its end and nobody else has the terminal open. So it is open here for
		// as long as the program is there.
		// Another writer in this session's original group can keep the slave
		// open after its leader exits. Act only while the unreaped leader
		// reserves the group number. The master still has the final bytes.
		if processgroup.AwaitEnd(c.Process.Pid) {
			_ = processgroup.Signal(c.Process.Pid, syscall.SIGKILL)
		}
		_ = slave.Close()
		done <- c.Wait()
		close(done)
	}()
	return master, Exit(done), nil
}
