//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package pty

import (
	"os"
	"slices"
	"testing"
	"time"

	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/screen"
)

// gone waits for the end of c's program, and returns every frame until then.
func gone(t *testing.T, c *PTYConnector) (frames []Frame) {
	t.Helper()
	for deadline := time.Now().Add(lastOutputFor + 3*time.Second); c.IsConnected(); time.Sleep(time.Millisecond) {
		frames = append(frames, c.PollMessages()...)
		if time.Now().After(deadline) {
			t.Fatal("it did not end")
		}
	}
	return append(frames, c.PollMessages()...)
}

// TestFailedWritesCorpus replays ptyconnector § failed_writes. This port reads the terminal
// all the time, so what is left may come with a poll after the input.
func TestFailedWritesCorpus(t *testing.T) {
	var corpus struct {
		FailedWrites []struct {
			Name        string
			FlowPaused  bool `json:"flow_paused"`
			Left        []string
			Messages    []map[string]any
			PolledAfter []map[string]any `json:"polled_after"`
		} `json:"failed_writes"`
	}
	decodePTYCorpus(t, &corpus)
	if len(corpus.FailedWrites) == 0 {
		t.Fatal("no rows")
	}
	for _, row := range corpus.FailedWrites {
		c, err := NewPTYConnector("s", "S", map[string]any{"command": "/bin/sh"})
		if err != nil {
			t.Fatal(err)
		}
		// The reading end of a pipe takes no input.
		r, w, err := os.Pipe()
		if err != nil {
			t.Fatal(err)
		}
		c.hasMaster(r)
		c.decoder, c.readDone = &screen.UTF8Decoder{}, make(chan struct{})
		if row.FlowPaused {
			c.HandleControl("flow_pause")
		}
		frames := c.HandleInput(t.Context(), "x")
		for _, data := range row.Left {
			raw := make([]byte, 0, len(data))
			for _, char := range data {
				raw = append(raw, byte(char)) // a character of the row is a byte
			}
			if _, err := w.Write(raw); err != nil {
				t.Fatal(err)
			}
		}
		_ = w.Close()
		go c.readLoop(r)
		frames = append(frames, gone(t, c)...)
		if got := asJSON(t, frames[len(frames)-1:]); !slices.EqualFunc(got, row.Messages, sameFrame) {
			t.Errorf("%s: %v, want %v", row.Name, got, row.Messages)
		}
		if got := asJSON(t, c.PollMessages()); len(got) != len(row.PolledAfter) {
			t.Errorf("%s: polled %v after", row.Name, got)
		}
		_ = r.Close()
	}
}

func sameFrame(a, b map[string]any) bool { return a["type"] == b["type"] && a["screen"] == b["screen"] }

// A terminal that somebody else holds open is given up after a write that failed.
func TestATerminalWithoutAnEndIsGivenUp(t *testing.T) {
	c, _ := onAPipe(t, map[string]any{})
	c.readDone = make(chan struct{})
	_ = c.master.Close()
	begun := time.Now()
	c.HandleInput(t.Context(), "x")
	if !c.IsConnected() {
		t.Error("it ended before it was read")
	}
	gone(t, c)
	if waited := time.Since(begun); waited < lastOutputFor {
		t.Errorf("given up after %v", waited)
	}
}

func TestTypingAfterAProgramHasEndedStillShowsWhatItSaid(t *testing.T) {
	for _, control := range []string{"flow_resume", "flow_pause"} {
		c := makeConn(t, "/bin/sh", []string{"-c", "echo last words"}, nil)
		if err := c.Start(t.Context()); err != nil {
			t.Fatal(err)
		}
		c.HandleControl(control)
		time.Sleep(300 * time.Millisecond)
		var frames []Frame
		for range 3 {
			frames = append(frames, c.HandleInput(t.Context(), "x")...)
		}
		frames = append(frames, gone(t, c)...)
		if said := frames[len(frames)-1]["screen"]; said != "last words\r\n" {
			t.Errorf("%s: %q", control, said)
		}
		_ = c.Stop(t.Context())
	}
}
