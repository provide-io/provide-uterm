//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package manager

import (
	"os"
	"path/filepath"
	"strings"
	"syscall"
	"testing"
	"time"

	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/processgroup"
	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/processgroup/processgrouptest"
)

// stopped starts a worker of script, waits until it says "up", stops it and
// returns its group.
func stopped(t *testing.T, script string, timeout time.Duration) int {
	t.Helper()
	m := testManager(t, nil)
	proc, err := m.PM.spawnProcess("agent_001", []string{"/bin/sh", "-c", script}, map[string]string{"PATH": os.Getenv("PATH")})
	if err != nil {
		t.Fatal(err)
	}
	t.Cleanup(func() { processgroup.KillTheRest(proc.PID()) })
	waitFor(t, "the worker", func() bool {
		log, _ := os.ReadFile(filepath.Join(m.PM.logDir, "agent_001.log"))
		return strings.Contains(string(log), "up")
	})
	m.PM.stopProcessTree("agent_001", proc, timeout)
	return proc.PID()
}

// A signal misses the child that is being forked while it is sent, whether the
// worker goes when it is asked to or has to be killed.
func TestStoppingAWorkerLeavesNobody(t *testing.T) {
	for name, script := range map[string]string{
		"asked":                      processgrouptest.Forking,
		"killed":                     "trap '' TERM; " + processgrouptest.Forking,
		"asked, and one who refuses": "(trap '' TERM; echo up; exec sleep 60) & exec sleep 60",
	} {
		for range 4 {
			if processgroup.Alive(stopped(t, script, 200*time.Millisecond), time.Now().Add(time.Minute)) {
				t.Errorf("%s: somebody got away", name)
			}
		}
	}
}

// A worker that ended by itself may have left its children, which are stopped
// when it is.
func TestStoppingAnEndedWorkerStopsItsChildren(t *testing.T) {
	m := testManager(t, nil)
	proc, err := m.PM.spawnProcess("agent_001", []string{"/bin/sh", "-c", "sleep 60 & exit 3"}, map[string]string{"PATH": os.Getenv("PATH")})
	if err != nil {
		t.Fatal(err)
	}
	t.Cleanup(func() { processgroup.KillTheRest(proc.PID()) })
	if err := proc.WaitExit(5 * time.Second); err != nil {
		t.Fatal(err)
	}
	if !proc.GroupLives() {
		t.Fatal("nobody is left to be stopped")
	}
	m.PM.stopProcessTree("agent_001", proc, time.Second)
	if processgroup.Alive(proc.PID(), time.Now().Add(time.Minute)) {
		t.Error("somebody got away")
	}
	// Once nobody is left, the number may be somebody else's.
	waitFor(t, "the group to be known as gone", func() bool { return !proc.GroupLives() })
}

// Whoever needs a moment to clean up when the worker is gone has it.
func TestStoppingAWorkerLetsTheOthersFinish(t *testing.T) {
	file := filepath.Join(t.TempDir(), "done")
	stopped(t, "(trap 'sleep 0.1; echo > "+file+"; exit' TERM; echo up; while :; do sleep 0.01; done) & exec sleep 60", time.Second)
	if _, err := os.Stat(file); err != nil {
		t.Error("the clean-up was cut short")
	}
}

// Once a worker has been reaped, its number may be somebody else's.
func TestAnEndedWorkerIsNotSignalled(t *testing.T) {
	m := testManager(t, nil)
	proc := &fakeProc{pid: 4242, exited: true}
	m.PM.stopProcessTree("agent_001", proc, time.Millisecond)
	if sent := proc.sent(); len(sent) != 0 {
		t.Errorf("sent %v", sent)
	}
	ended, err := m.PM.spawnProcess("agent_002", []string{"true"}, nil)
	if err != nil {
		t.Fatal(err)
	}
	if err := ended.WaitExit(5 * time.Second); err != nil {
		t.Fatal(err)
	}
	if err := ended.SignalGroup(syscall.SIGTERM); err == nil {
		t.Error("an ended worker was signalled")
	}
}
