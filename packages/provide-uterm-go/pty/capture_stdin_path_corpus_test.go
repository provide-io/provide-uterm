//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package pty

import (
	"encoding/json"
	"maps"
	"os"
	"testing"
)

// TestStdinPathCorpus replays ptycapture_golden.json § stdin_path: where the
// keystrokes go after each announcement of the program and each change of the
// config.
func TestStdinPathCorpus(t *testing.T) {
	raw, err := os.ReadFile("../../provide-uterm-ts/testdata/ptycapture_golden.json")
	if err != nil {
		t.Fatal(err)
	}
	var corpus struct {
		Cases [][]struct {
			Announce *string
			Config   map[string]any
			Path     string
		} `json:"stdin_path"`
	}
	if err := json.Unmarshal(raw, &corpus); err != nil {
		t.Fatal(err)
	}
	if len(corpus.Cases) == 0 {
		t.Fatal("stdin_path has no rows")
	}
	orig := isDescendantOf
	isDescendantOf = func(int, int) bool { return true }
	defer func() { isDescendantOf = orig }()
	for i, steps := range corpus.Cases {
		c := startedPamCaptureConn(t)
		for j, step := range steps {
			if step.Announce != nil {
				c.capture.enqueue(CaptureFrame{Channel: ChannelInput, Data: []byte(*step.Announce), PeerPid: 1234})
				c.PollMessages()
			} else {
				config := map[string]any{"socket_path": pamCapSocket}
				maps.Copy(config, step.Config)
				if applied, err := c.Reconfigure(config); !applied || err != nil {
					t.Fatalf("case %d, step %d: applied %t, %v", i, j, applied, err)
				}
			}
			if c.stdinSocketPath != step.Path {
				t.Errorf("case %d, step %d: the keystrokes go to %q, want %q", i, j, c.stdinSocketPath, step.Path)
			}
		}
	}
}
