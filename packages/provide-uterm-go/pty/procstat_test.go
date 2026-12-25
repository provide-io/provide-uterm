//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package pty

import (
	"fmt"
	"io"
	"net"
	"os"
	"path/filepath"
	"slices"
	"strconv"
	"testing"
)

// fakeProc is a /proc of the given stat lines, by pid.
func fakeProc(t *testing.T, stats map[int]string) {
	t.Helper()
	saved := procRoot
	t.Cleanup(func() { procRoot = saved })
	procRoot = t.TempDir()
	for pid, line := range stats {
		dir := filepath.Join(procRoot, strconv.Itoa(pid))
		if err := os.Mkdir(dir, 0o755); err != nil {
			t.Fatal(err)
		}
		if err := os.WriteFile(filepath.Join(dir, "stat"), []byte(line), 0o600); err != nil {
			t.Fatal(err)
		}
	}
}

func TestProcStatReadsPastTheCommandName(t *testing.T) {
	fakeProc(t, map[int]string{7: "7 (a) b) c) S 1 2\n", 8: "8 no name"})
	if fields, ok := ProcStat(7); !ok || !slices.Equal(fields, []string{"S", "1", "2"}) {
		t.Fatalf("ProcStat = %q, %t", fields, ok)
	}
	for _, pid := range []int{8, 9, 0, -1} {
		if fields, ok := ProcStat(pid); ok {
			t.Errorf("ProcStat(%d) = %q", pid, fields)
		}
	}
}

// Who announces a keystroke socket must descend from the login it is for.
func TestIsDescendantOfWalksUpTheParents(t *testing.T) {
	stats := map[int]string{
		1:  "1 (init) S 0 0",
		20: "20 (sshd) S 1 1",
		21: "21 (bash) S 20 1",
		22: "22 (sh) S 21 1",
		30: "30 (short) S",
		31: "31 (odd) S parent",
	}
	for pid := 1000; pid < 1100; pid++ {
		stats[pid] = fmt.Sprintf("%d (deep) S %d 1", pid, pid-1)
	}
	fakeProc(t, stats)
	for _, row := range []struct {
		pid, ancestor int
		want          bool
	}{
		{20, 20, true}, {22, 20, true}, {22, 1, true},
		{20, 22, false}, {22, 99, false}, {99, 20, false}, {30, 20, false}, {31, 20, false},
		{1064, 1000, true}, {1065, 1000, false},
	} {
		if got := isDescendantOf(row.pid, row.ancestor); got != row.want {
			t.Errorf("isDescendantOf(%d, %d) = %t", row.pid, row.ancestor, got)
		}
	}
}

func TestALoginPidNoProcessCanHaveIsNone(t *testing.T) {
	if pid, ok := loginPidFromSessionID("pam-alice-capture-99999999999999999999-1"); ok {
		t.Fatalf("pid %d", pid)
	}
}

// A new path ends the connection to the old one: the next keystroke must reach
// the socket the producer reads now.
func TestANewInputPathClosesTheOldWriter(t *testing.T) {
	saved := isDescendantOf
	isDescendantOf = func(int, int) bool { return true }
	t.Cleanup(func() { isDescendantOf = saved })
	c := startedPamCaptureConn(t)
	writer, old := net.Pipe()
	t.Cleanup(func() { _ = old.Close() })
	c.stdinWriter = writer
	c.capture.enqueue(CaptureFrame{Channel: ChannelInput, Data: []byte(pamStdinSock), PeerPid: 1234})
	c.PollMessages()
	if _, err := old.Read(make([]byte, 1)); err != io.EOF {
		t.Errorf("the old socket is still connected: %v", err)
	}
	if c.stdinWriter != nil || c.stdinSocketPath != pamStdinSock {
		t.Errorf("writer %v, path %q", c.stdinWriter, c.stdinSocketPath)
	}
}
