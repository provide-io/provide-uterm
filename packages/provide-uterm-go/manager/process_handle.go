//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package manager

import (
	"errors"
	"os"
	"os/exec"
	"sync"
	"syscall"
	"time"

	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/processgroup"
)

// errWaitTimeout is returned by processHandle.WaitExit when the process does
// not exit within the deadline, mirroring Python's asyncio.TimeoutError.
var errWaitTimeout = errors.New("process did not exit within timeout")

// processHandle abstracts a spawned OS process so tests can inject fakes in
// place of a real child. It mirrors the subset of subprocess.Popen the manager
// relies on: pid, poll(), wait(timeout), and killpg.
type processHandle interface {
	// PID returns the child's process id.
	PID() int
	// Poll returns (returncode, exited). exited is false while running,
	// mirroring Popen.poll() returning None.
	Poll() (int, bool)
	// WaitExit blocks until the process exits or timeout elapses (returns
	// errWaitTimeout on timeout).
	WaitExit(timeout time.Duration) error
	// GroupLives reports whether the process, or somebody else of its group, is
	// still there to be signalled.
	GroupLives() bool
	// SignalGroup sends sig to the process group. It fails once nobody is left.
	SignalGroup(sig syscall.Signal) error
	// FinishGroup ends whatever is left of the group after its leader was
	// stopped.
	FinishGroup()
}

// managedProcess is the real processHandle backed by an *exec.Cmd. A single
// reaper goroutine calls Wait() exactly once and records the exit code.
type managedProcess struct {
	pid int
	cmd *exec.Cmd

	mu       sync.Mutex
	exited   bool
	exitCode int
	done     chan struct{}
	// groupGone is that nobody has been left in the group since the process
	// ended, so that its number may be somebody else's by now.
	groupGone bool
}

// newManagedProcess starts the reaper goroutine for an already-started cmd.
func newManagedProcess(cmd *exec.Cmd) *managedProcess {
	p := &managedProcess{pid: cmd.Process.Pid, cmd: cmd, done: make(chan struct{})}
	go p.reap()
	return p
}

// reap waits for the child and records its exit code.
func (p *managedProcess) reap() {
	err := p.cmd.Wait()
	code := 0
	if err != nil {
		var ee *exec.ExitError
		if errors.As(err, &ee) {
			// ExitCode() is -1 when the process was terminated by a signal,
			// which the manager treats as a non-zero (error) exit.
			code = ee.ExitCode()
		} else {
			code = -1
		}
	}
	left := p.othersLive()
	p.mu.Lock()
	p.exited = true
	p.exitCode = code
	p.groupGone = !left
	p.mu.Unlock()
	close(p.done)
	// A number is not given away while somebody lives in its group, nor right
	// after.
	for ; left; left = p.othersLive() {
		time.Sleep(orphanPoll)
	}
	p.mu.Lock()
	p.groupGone = true
	p.mu.Unlock()
}

// orphanPoll is how often the children that an ended process left are looked for.
const orphanPoll = 250 * time.Millisecond

func (p *managedProcess) othersLive() bool {
	return processgroup.Alive(p.pid, time.Now().Add(stragglerGrace))
}

// GroupLives reports whether anybody of the group is left.
func (p *managedProcess) GroupLives() bool {
	p.mu.Lock()
	defer p.mu.Unlock()
	return !p.groupGone
}

// PID returns the child pid.
func (p *managedProcess) PID() int { return p.pid }

// Poll returns (returncode, exited).
func (p *managedProcess) Poll() (int, bool) {
	p.mu.Lock()
	defer p.mu.Unlock()
	return p.exitCode, p.exited
}

// WaitExit blocks until exit or timeout.
func (p *managedProcess) WaitExit(timeout time.Duration) error {
	select {
	case <-p.done:
		return nil
	case <-time.After(timeout):
		return errWaitTimeout
	}
}

// SignalGroup signals the child's process group, which has the child's number.
func (p *managedProcess) SignalGroup(sig syscall.Signal) error {
	if !p.GroupLives() {
		return os.ErrProcessDone // its number may be somebody else's by now
	}
	return processgroup.Signal(p.pid, sig)
}

// stragglerGrace is how long the members of a group that outlive its stopped
// leader have for their own clean-up before they are killed, and stragglerPoll
// how often they are looked for.
const (
	stragglerGrace = 500 * time.Millisecond
	stragglerPoll  = 20 * time.Millisecond
)

// FinishGroup waits for the rest of the group, and kills who stays.
func (p *managedProcess) FinishGroup() {
	for deadline := time.Now().Add(stragglerGrace); processgroup.Alive(p.pid, deadline); time.Sleep(stragglerPoll) {
		if time.Now().After(deadline) {
			processgroup.KillTheRest(p.pid)
			return
		}
	}
}
