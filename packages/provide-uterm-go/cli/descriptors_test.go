//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package cli

import (
	"fmt"
	"net/http"
	"os"
	"os/exec"
	"testing"
	"time"

	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/tunnelclient"
)

// countsAlone is set for the process that counts what it has open.
const countsAlone = "UTERM_TEST_COUNTS_DESCRIPTORS"

// Programs that came and went leave nothing open, neither in the server nor at the end of
// `uterm share`: no descriptor, and so no terminal. It runs in a process of its own, since
// it counts what that has.
func TestProgramsThatCameAndWentLeaveNothingOpen(t *testing.T) {
	if os.Getenv(countsAlone) != "" {
		countDescriptors(t)
		return
	}
	binary, err := os.Executable()
	if err != nil {
		t.Fatal(err)
	}
	alone := exec.CommandContext(t.Context(), binary, "-test.run=^"+t.Name()+"$", "-test.count=1") //nolint:gosec // this test
	alone.Env = append(os.Environ(), countsAlone+"=1")
	if said, err := alone.CombinedOutput(); err != nil {
		t.Errorf("%v\n%s", err, said)
	}
}

// openNow is how many descriptors this process has, with the one that this takes.
func openNow(t *testing.T) int {
	t.Helper()
	open, err := os.ReadDir("/dev/fd")
	if err != nil {
		t.Fatal(err)
	}
	return len(open)
}

// scripts are programs that come to their end differently: with their session, by
// themselves, and leaving behind another that holds their terminal.
func scripts() []string {
	return []string{"echo ready; exec cat", "echo ready", "trap '' HUP; sleep 20 & echo ready"}
}

func (s *provenServer) hosts(id, script string) {
	s.Helper()
	path := sessionsPath + "/" + id
	if made := s.do(ask{path: sessionsPath, body: document{
		"session_id": id, "connector_type": "pty", "auto_start": true,
		"connector_config": document{"command": "/bin/sh", "args": []any{"-c", script}},
	}}); made.status != http.StatusOK {
		s.Fatalf("%d %s", made.status, made.body)
	}
	state := "stopped"
	if script == scripts()[0] {
		state = "running"
	}
	var last document
	if !s.eventually(func() bool {
		last = s.do(ask{path: path}).object
		// It is stopped before it starts, too.
		return last["lifecycle_state"] == state && (state == "running" || last["stopped_at"] != nil)
	}) {
		s.Fatalf("%q is not %s: %v", script, state, last)
	}
	if gone := s.do(ask{method: http.MethodDelete, path: path}); gone.status != http.StatusOK {
		s.Fatalf("%d %s", gone.status, gone.body)
	}
}

func sharesOnce(t *testing.T, script string) {
	t.Helper()
	program, err := tunnelclient.SpawnPTY([]string{"/bin/sh", "-c", script})
	if err != nil {
		t.Fatal(err)
	}
	if _, err := program.Read(make([]byte, 5)); err != nil {
		t.Error(err)
	}
	if err := program.Close(); err != nil {
		t.Error(err)
	}
}

func countDescriptors(t *testing.T) {
	const programs = 30
	proof{ask: func(s *provenServer) any {
		// What is opened once and kept is there after the first round.
		for i, script := range scripts() {
			s.hosts(fmt.Sprintf("first%d", i), script)
			sharesOnce(t, script)
		}
		time.Sleep(time.Second)
		before, now := openNow(t), 0
		for i := range programs {
			script := scripts()[i%len(scripts())]
			s.hosts(fmt.Sprintf("s%d", i), script)
			sharesOnce(t, script)
		}
		if !s.eventually(func() bool { now = openNow(t); return now <= before }) {
			t.Errorf("%d are open, %d were", now, before)
		}
		return nil
	}}.answer(t, document{"sessions": []any{}})
}
