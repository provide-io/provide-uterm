//go:build unix

//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package worker

import (
	"bytes"
	"encoding/json"
	"fmt"
	"os"
	"path/filepath"
	"strings"
	"testing"

	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/sharedcorpus"
)

func TestWorkerEmulator(t *testing.T) {
	var corpus struct {
		Controls []struct {
			Name, Input, Text string
			X, Y              int
		}
		Queries []struct{ Input, Reply string }
		Modes   []struct{ Name, Set, Reset string }
	}
	data, err := os.ReadFile(filepath.Join(sharedcorpus.RepoRoot(t), "spec", "worker_emulator.json"))
	if err != nil {
		t.Fatal(err)
	}
	if err = json.Unmarshal(data, &corpus); err != nil {
		t.Fatal(err)
	}
	for _, c := range corpus.Controls {
		t.Run("controls/"+c.Name, func(t *testing.T) {
			for split := 0; split <= len(c.Input); split++ {
				tr := configuredTerminal(-1, Config{RemoteOutput: strings.ToLower})
				tr.output([]byte(c.Input[:split]))
				tr.output([]byte(c.Input[split:]))
				local, remote := tr.emu.GetSnapshot(), tr.remote.GetSnapshot()
				if got := strings.TrimSpace(local.Screen); got != c.Text || local.Cursor.X != c.X || local.Cursor.Y != c.Y || strings.TrimSpace(remote.Screen) != strings.ToLower(c.Text) || local.Cursor != remote.Cursor {
					t.Fatalf("split %d local=%q cursor=%v remote=%q cursor=%v", split, got, local.Cursor, strings.TrimSpace(remote.Screen), remote.Cursor)
				}
			}
		})
	}
	for i, c := range corpus.Queries {
		t.Run(fmt.Sprintf("query/%d", i), func(t *testing.T) {
			defer func(saved func(int, []byte) (int, error)) { writePTY = saved }(writePTY)
			for split := 0; split <= len(c.Input); split++ {
				var replies, hub, local bytes.Buffer
				writePTY = func(_ int, p []byte) (int, error) { return replies.Write(p) }
				tr := configuredTerminal(-1, Config{RemoteOutput: strings.ToLower})
				tr.output([]byte("\x1b[2;3H"))
				tr.local = &client{out: make(chan []byte, 16)}
				tr.AddWatch(func(_ map[string]any, p []byte) { hub.Write(p) })
				tr.output([]byte(c.Input[:split]))
				tr.output([]byte(c.Input[split:]))
				for len(tr.local.out) > 0 {
					local.Write(<-tr.local.out)
				}
				if replies.String() != c.Reply || hub.Len() != 0 || local.Len() != 0 {
					t.Fatalf("split %d %q got %q want %q local %q hub %q", split, c.Input, replies.String(), c.Reply, local.String(), hub.String())
				}
			}
		})
	}
	for _, c := range corpus.Modes {
		t.Run("mode/"+c.Name, func(t *testing.T) {
			for split := 0; split <= len(c.Set); split++ {
				tr := configuredTerminal(-1, Config{RemoteOutput: func(s string) string { return s }})
				tr.output([]byte(c.Set[:split]))
				tr.output([]byte(c.Set[split:]))
				want := c.Set
				switch c.Name {
				case "keyboard":
					want = "\x1b[=1u"
				case "indexed":
					want = "38;5;131m"
				}
				if !bytes.Contains(tr.repaint(), []byte(want)) || !strings.Contains(tr.Snapshot()["ansi_repaint"].(string), want) {
					t.Fatalf("split %d missing %q", split, want)
				}
				tr.output([]byte(c.Reset))
				if bytes.Contains(tr.repaint(), []byte(want)) || strings.Contains(tr.Snapshot()["ansi_repaint"].(string), want) {
					t.Fatalf("reset retained %q", want)
				}
			}
		})
	}
}

func TestWorkerAlternateBuffer(t *testing.T) {
	tr := newTerminal(-1)
	tr.output([]byte("shell\x1b[?1049h\x1b[2J\x1b[Happ"))
	if !strings.HasPrefix(tr.emu.GetSnapshot().Screen, "app") {
		t.Fatal("alternate screen not drawn")
	}
	tr.output([]byte("\x1b[?1049l!"))
	if !strings.HasPrefix(tr.emu.GetSnapshot().Screen, "shell!") {
		t.Fatal("primary screen not restored")
	}
}

func TestPersistentStreamBoundaries(t *testing.T) {
	s := newWorkerScreen(80, 24)
	data := "A\u0090hidden\u009c\u009b6nB\u009d2;title\u009c\x1b]11;?\x1b[5n"
	visible, response := s.consume(data)
	if visible != "AB\x1b]2;title\x1b\\" || response != "\x1b[1;2R\x1b[0n" {
		t.Fatalf("visible=%q reply=%q", visible, response)
	}
	long := strings.Repeat("1", 1<<16)
	visible, response = s.consume("\x1b]" + long + "\a\x1b[" + long + "m\x1b_" + long + "\x1b\\\x1b[?1$p\x1b[18t\x1b[>q\x1b[?4m\x1b[>4;3m")
	if visible != "" || response != "" || s.pending.Len() > 4096 {
		t.Fatal("unsupported requests or oversized data leaked")
	}
	_, response = s.consume("\x1b[3;9r\x1b[?6h\x1b[2;3H\x1b[6n")
	if response != "\x1b[2;3R" {
		t.Fatalf("origin reply %q", response)
	}
}

func TestKeyboardRepaintStack(t *testing.T) {
	s := newWorkerScreen(80, 24)
	visible, _ := s.consume("\x1b[>1u\x1b[=4;2u\x1b[=1;3u\x1b[=1;9u\x1b[=<u\x1b[>4;2m")
	if visible != "\x1b[=1u\x1b[=5u\x1b[=4u\x1b[>4;2m" || s.Screen().Cursor().Attrs.Underscore {
		t.Fatalf("unexpected keyboard output %q", visible)
	}
	for range 2 {
		if got := paint(s); strings.Contains(got, "\x1b[>1u") || !strings.Contains(got, "\x1b[=4u") {
			t.Fatal("keyboard stack changed on repaint")
		}
	}
	s.consume(strings.Repeat("\x1b[>1u", 32))
	if len(s.stack) > 16 {
		t.Fatal("stack exceeded limit")
	}
	s.consume("\x1b[<99u\x1b[>4m")
	if s.flags != 0 || s.modify != 0 {
		t.Fatal("reset failed")
	}
	s.consume("\x1b[>1u\x1bc")
	if s.flags != 0 || len(s.stack) != 0 {
		t.Fatal("RIS did not clear stack")
	}
}

func TestDetachedQueryOrigin(t *testing.T) {
	defer func(saved func(int, []byte) (int, error)) { writePTY = saved }(writePTY)
	var child bytes.Buffer
	writePTY = func(_ int, p []byte) (int, error) { return child.Write(p) }
	tr := configuredTerminal(-1, Config{RemoteOutput: func(string) string { return "hidden\x1b[6n" }})
	tr.output([]byte("A\x1b[6nB\x1b[?6n"))
	if child.String() != "\x1b[1;2R\x1b[?1;3R" {
		t.Fatalf("detached replies %q", child.String())
	}
	if got := strings.TrimSpace(tr.Snapshot()["screen"].(string)); got != "hidden" {
		t.Fatalf("filtered state %q", got)
	}
}
