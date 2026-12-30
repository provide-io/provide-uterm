//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package processgroup

import (
	"bufio"
	"errors"
	"os"
	"os/exec"
	"path/filepath"
	"slices"
	"syscall"
	"testing"
	"testing/synctest"
	"time"

	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/processgroup/processgrouptest"
)

// procTable is a /proc of the given stat lines, by pid.
func procTable(t *testing.T, stats map[string]string) {
	t.Helper()
	saved := procRoot
	t.Cleanup(func() { procRoot = saved })
	procRoot = t.TempDir()
	for pid, line := range stats {
		dir := filepath.Join(procRoot, pid)
		if err := os.Mkdir(dir, 0o755); err != nil {
			t.Fatal(err)
		}
		if err := os.WriteFile(filepath.Join(dir, "stat"), []byte(line), 0o600); err != nil {
			t.Fatal(err)
		}
	}
}

func TestProcStatReadsPastTheCommandName(t *testing.T) {
	procTable(t, map[string]string{"7": "7 (a) b) c) S 1 2\n", "8": "8 no name"})
	if fields, ok := ProcStat(7); !ok || !slices.Equal(fields, []string{"S", "1", "2"}) {
		t.Fatalf("ProcStat = %q, %t", fields, ok)
	}
	for _, pid := range []int{8, 9, 0, -1} {
		if fields, ok := ProcStat(pid); ok {
			t.Errorf("ProcStat(%d) = %q", pid, fields)
		}
	}
}

// A child is waited for and stays to be reaped; without one there is no wait.
func TestAwaitEndLeavesTheChildToBeReaped(t *testing.T) {
	child := exec.Command("/bin/sh", "-c", "sleep 0.2; exit 3")
	if err := child.Start(); err != nil {
		t.Fatal(err)
	}
	begun := time.Now()
	if !AwaitEnd(child.Process.Pid) {
		t.Fatal("did not observe the child exit")
	}
	if took := time.Since(begun); took < 150*time.Millisecond {
		t.Errorf("waited %s", took)
	}
	if err := child.Process.Signal(syscall.Signal(0)); err != nil {
		t.Errorf("its number is given away: %v", err)
	}
	if _ = child.Wait(); child.ProcessState.ExitCode() != 3 {
		t.Errorf("reaped %v", child.ProcessState)
	}
	if AwaitEnd(child.Process.Pid) {
		t.Fatal("child was already reaped")
	}
}

func TestTheProcessTableTellsWhoLivesInAGroup(t *testing.T) {
	for stat, lives := range map[string]bool{
		"7 (sh) S 1 7 7 0":           true,
		"8 (sh) R 7 7 7 0":           true,
		"8 (a ) Z 1 9 (b) D 7 7 7 0": true,
		"8 (sh) Z 1 7 7 0":           false,
		"8 (sh) X 1 7 7 0":           false,
		"8 (sh) x 1 7 7 0":           false,
		"8 (sh) S 7 8 8 0":           false,
		"8 (sh) S 7":                 false,
		"8 (sh) S 7 seven 7 0":       false,
		"8 sh S 7 7 7 0":             false,
		"":                           false,
	} {
		procTable(t, map[string]string{"1": "1 (init) S 0 1 1", "8": stat, "self": "8 (sh) S 1 7 7 0"})
		if somebodyLives(7, soon()) != lives {
			t.Errorf("%q: want %v", stat, lives)
		}
	}
	procRoot = filepath.Join(t.TempDir(), "none")
	if !somebodyLives(7, soon()) {
		t.Error("without a process table nobody is known to be dead")
	}
}

// soon is time enough to read the whole process table.
func soon() time.Time { return time.Now().Add(time.Minute) }

// Reading a long process table can take seconds. It ends when its time is up, and
// then nobody is known to be dead.
func TestTheProcessTableIsReadForALimitedTime(t *testing.T) {
	procTable(t, map[string]string{"8": "8 (sh) Z 1 7 7 0"})
	if !somebodyLives(7, time.Now()) {
		t.Error("the table was read when its time was up")
	}
}

func start(t *testing.T, script string) (cmd *exec.Cmd, up func()) {
	t.Helper()
	cmd = exec.Command("/bin/sh", "-c", script)
	cmd.SysProcAttr = &syscall.SysProcAttr{Setpgid: true}
	stdout, err := cmd.StdoutPipe()
	if err != nil {
		t.Fatal(err)
	}
	if err := cmd.Start(); err != nil {
		t.Fatal(err)
	}
	return cmd, func() {
		t.Helper()
		if line, err := bufio.NewReader(stdout).ReadString('\n'); line != "up\n" {
			t.Fatalf("read %q, %v", line, err)
		}
	}
}

// Nobody reaps an orphan where the first process is no init, as in most
// containers.
func TestTheDeadNobodyHasReapedAreNotLeft(t *testing.T) {
	cmd, _ := start(t, "exit 0")
	defer func() { _ = cmd.Wait() }()
	for deadline := time.Now().Add(10 * time.Second); Alive(cmd.Process.Pid, soon()); time.Sleep(time.Millisecond) {
		if time.Now().After(deadline) {
			t.Fatal("a dead process is said to live")
		}
	}
	started := time.Now()
	KillTheRest(cmd.Process.Pid)
	if took := time.Since(started); took > killedGrace/2 {
		t.Errorf("the dead were killed for %v", took)
	}
}

func TestSomeGroupsAreNeverSignalled(t *testing.T) {
	for _, leader := range []int{-1 << 31, -1, 0, 1, syscall.Getpgrp()} {
		if err := Signal(leader, 0); !errors.Is(err, syscall.EPERM) {
			t.Errorf("group %d: %v", leader, err)
		}
		if Alive(leader, soon()) {
			t.Errorf("group %d is alive", leader)
		}
	}
}

func TestWhoeverIsForkedDuringTheKillIsKilledToo(t *testing.T) {
	for range 12 {
		cmd, up := start(t, processgrouptest.Forking)
		up()
		leader := cmd.Process.Pid
		if err := Signal(leader, syscall.SIGKILL); err != nil {
			t.Error(err)
		}
		_ = cmd.Process.Kill()
		_, _ = cmd.Process.Wait()
		KillTheRest(leader)
		if Alive(leader, soon()) {
			t.Error("somebody got away")
		}
	}
}

func TestCleanupRetriesUntilTheGroupIsGone(t *testing.T) {
	synctest.Test(t, func(t *testing.T) {
		started := time.Now()
		attempts := 0
		retryCleanup(func(deadline time.Time) bool {
			if !deadline.Equal(started.Add(killedGrace)) {
				t.Fatal("cleanup moved its deadline")
			}
			if elapsed := time.Since(started); elapsed != time.Duration(attempts)*killedPoll {
				t.Fatalf("attempt %d after %v", attempts, elapsed)
			}
			attempts++
			return attempts < 3
		})
		if attempts != 3 || time.Since(started) != 2*killedPoll {
			t.Fatalf("got %d attempts in %v", attempts, time.Since(started))
		}
	})
}

func TestCleanupStopsWhenTheLastCheckUsesTheRemainingTime(t *testing.T) {
	synctest.Test(t, func(t *testing.T) {
		started := time.Now()
		retryCleanup(func(deadline time.Time) bool {
			if time.Since(started) != 0 {
				t.Fatal("another attempt after the deadline")
			}
			time.Sleep(time.Until(deadline))
			return true
		})
		if elapsed := time.Since(started); elapsed != killedGrace {
			t.Fatalf("cleanup took %v", elapsed)
		}
	})
}
