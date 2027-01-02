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
		Styles []struct {
			Input            string
			Expected, Absent []string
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
	for i, c := range corpus.Styles {
		t.Run(fmt.Sprintf("style/%d", i), func(t *testing.T) {
			sgr := "\x1b[0"
			for _, expected := range c.Expected {
				sgr += ";" + expected
			}
			sgr += "mX"
			for split := 0; split <= len(c.Input); split++ {
				tr := configuredTerminal(-1, Config{RemoteOutput: func(s string) string { return s }})
				tr.output([]byte(c.Input[:split]))
				tr.output([]byte(c.Input[split:]))
				for _, paint := range []string{string(tr.repaint()), tr.Snapshot()["ansi_repaint"].(string)} {
					if !strings.Contains(paint, sgr) || strings.TrimSpace(tr.emu.GetSnapshot().Screen) != "X" {
						t.Fatalf("split %d of %q: missing %q, got %.200q", split, c.Input, sgr, paint)
					}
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
	if visible != "" || response != "\x1b[?1;2$y" || s.pending.Len() > 4096 {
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

func TestWorkerPrivateModeReport(t *testing.T) {
	screen := newWorkerScreen(80, 24)
	for _, mode := range []int{1, 5, 6, 7, 25, 47, 1000, 1002, 1003, 1004, 1005, 1006, 1015, 1047, 1049, 2004} {
		for _, change := range []struct {
			suffix   string
			reported int
		}{{"h", 1}, {"l", 2}} {
			prefix := fmt.Sprintf("\x1b[?%d", mode)
			visible, got := screen.consume(prefix + change.suffix + prefix + "$p")
			if visible != prefix+change.suffix || got != fmt.Sprintf("%s;%d$y", prefix, change.reported) {
				t.Errorf("mode %d%s: got output %q reply %q", mode, change.suffix, visible, got)
			}
		}
	}
	_, got := screen.consume("\x1b[?99999999999999$p\x1b[>3u\x1b[?u\x1b[<u\x1b[?u")
	if got != "\x1b[?3u\x1b[?0u" {
		t.Fatalf("query did not use current keyboard flags: %q", got)
	}
}

func TestWorkerColors(t *testing.T) {
	cfg := Config{ID: "prompt", Argv: []string{"sh"}, Foreground: "#A0b1c2", Background: "#0102ff"}
	for _, invalid := range []string{"#abc1234", "ffffff", "#gg0000", "#ffffff\n"} {
		c := cfg
		c.Background = invalid
		if err := c.Validate(); err == nil || !strings.Contains(err.Error(), "#RRGGBB") {
			t.Errorf("accepted invalid colour %q: %v", invalid, err)
		}
	}
	for _, term := range []string{"\a", "\x1b\\"} {
		input := "\x1b]10;?" + term + "\x1b]11;?" + term
		for split := 0; split <= len(input); split++ {
			tr := configuredTerminal(-1, cfg)
			local, first := tr.emu.consume(input[:split])
			end, last := tr.emu.consume(input[split:])
			if local+end != "" || first+last != "\x1b]10;rgb:a0a0/b1b1/c2c2\x1b\\\x1b]11;rgb:0101/0202/ffff\x1b\\" {
				t.Fatalf("split %d, local %q, reply %q", split, local+end, first+last)
			}
		}
	}
}

func TestWorkerStylePen(t *testing.T) {
	s := newWorkerScreen(40, 4)
	s.consume("\x1b[2;8;4:3;38:2::255:0:2;48:5:8mX")
	if got := paint(s); strings.Count(got, "\x1b[0;2;4;8;38;2;255;0;2;48;5;8m") < 2 {
		t.Fatalf("missing cell or current pen: %q", got)
	}
	s.consume("\x1b[4:0;22;28mY\x1b[0mZ")
	if c := s.Screen().At(0, 1); c.Dim || c.Hidden || c.Underscore || c.FG != "ff0002" || c.BG != "index:8" {
		t.Fatalf("independent reset: %+v", c)
	}
	visible, _ := s.consume("\x1b[58:2::1:2:3m\x1b[38:2:1:2:999m\x1b[4:9m\x1b]8;;https://example.invalid/\aX\x1b]8;;\a")
	if visible != "X" {
		t.Fatalf("unsupported styles: %q", visible)
	}
}
