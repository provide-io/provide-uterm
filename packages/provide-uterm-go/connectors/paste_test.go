//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package connectors

import (
	"os/exec"
	"strings"
	"testing"
	"time"
)

// A terminal takes in a few KB at once. The rest of a long paste waits until the
// program reads on, and keeps nobody else waiting.
func TestALongPasteArrivesWhole(t *testing.T) {
	const readsLate = "stty raw -echo; echo ready; sleep 1; head -c 100000 | cksum; sleep 60"
	paste := strings.Repeat("abcdefghijklmnopqrstuvwxyz", 4000)[:100000]
	sum := exec.Command("cksum")
	sum.Stdin = strings.NewReader(paste)
	want, err := sum.Output()
	if err != nil {
		t.Fatal(err)
	}
	for kind, config := range map[string]map[string]any{
		"pty":   {"command": "/bin/sh", "args": []any{"-c", readsLate}},
		"shell": {"command": []string{"/bin/sh", "-c", readsLate}},
	} {
		t.Run(kind, func(t *testing.T) {
			c, err := Build("s1", "Session", kind, config)
			if err != nil {
				t.Fatal(err)
			}
			if err := c.Start(t.Context()); err != nil {
				t.Fatal(err)
			}
			defer func() { _ = c.Stop(t.Context()) }()
			eventually(t, "the program", shows(c, "ready"))
			begun := time.Now()
			for _, part := range []string{paste[:70000], paste[70000:]} {
				if err := c.HandleInput(t.Context(), part); err != nil {
					t.Fatal(err)
				}
			}
			if took := time.Since(begun); took > 500*time.Millisecond {
				t.Errorf("typing took %s", took)
			}
			eventually(t, "the paste", shows(c, strings.TrimSpace(string(want))))
		})
	}
}

// Who types to a program that reads nothing can still be told to stop.
func TestASessionThatReadsNothingCanBeStopped(t *testing.T) {
	for kind, config := range map[string]map[string]any{
		"pty":   {"command": "/bin/sh", "args": []any{"-c", "stty raw -echo; echo ready; sleep 60"}},
		"shell": {"command": []string{"/bin/sh", "-c", "stty raw -echo; echo ready; sleep 60"}},
	} {
		c, err := Build("s1", "Session", kind, config)
		if err != nil {
			t.Fatal(err)
		}
		if err := c.Start(t.Context()); err != nil {
			t.Fatal(err)
		}
		eventually(t, "the program", shows(c, "ready"))
		if err := c.HandleInput(t.Context(), strings.Repeat("x", 100000)); err != nil || !c.IsConnected() {
			t.Errorf("%s: a full terminal ended the session: %v", kind, err)
		}
		begun := time.Now()
		if err := c.Stop(t.Context()); err != nil || time.Since(begun) > 4*time.Second {
			t.Errorf("%s: stopped after %s: %v", kind, time.Since(begun), err)
		}
	}
}
