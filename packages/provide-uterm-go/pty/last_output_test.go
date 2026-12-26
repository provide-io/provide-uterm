//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package pty

import (
	"encoding/json"
	"os"
	"path/filepath"
	"slices"
	"strings"
	"testing"
	"time"

	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/screen"
	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/sharedcorpus"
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

// Hold the reader in the output sink, outside Read. Otherwise a blocked
// Read can keep the master descriptor alive even after Close.
type heldPTYOutput struct {
	want          string
	output        strings.Builder
	ready, resume chan struct{}
}

func (s *heldPTYOutput) Write(data []byte) (int, error) {
	s.output.Write(data)
	if s.want != "" && strings.Contains(s.output.String(), s.want) {
		close(s.ready)
		<-s.resume
		s.want = ""
	}
	return len(data), nil
}

func (*heldPTYOutput) Close() error { return nil }

func TestStopDrainsTheHangupHandler(t *testing.T) {
	raw, err := os.ReadFile(filepath.Join(sharedcorpus.RepoRoot(t), "spec", "pty_shutdown.json"))
	if err != nil {
		t.Fatal(err)
	}
	var shutdown struct{ Script, Ready, Saved string }
	if err := json.Unmarshal(raw, &shutdown); err != nil {
		t.Fatal(err)
	}
	saved := filepath.Join(t.TempDir(), "saved")
	c := makeConn(t, "/bin/sh", []string{"-c", shutdown.Script, saved}, nil)
	sink := &heldPTYOutput{want: shutdown.Ready, ready: make(chan struct{}), resume: make(chan struct{})}
	c.SetOutput(sink)
	if err := c.Start(t.Context()); err != nil {
		t.Fatal(err)
	}
	defer func() { _ = c.Stop(t.Context()) }()
	select {
	case <-sink.ready:
	case <-time.After(3 * time.Second):
		close(sink.resume)
		t.Fatal("program never became ready")
	}
	stopped := make(chan error, 1)
	go func() { stopped <- c.Stop(t.Context()) }()
	for until := time.Now().Add(stopGraceWindow / 2); time.Now().Before(until); time.Sleep(time.Millisecond) {
		if _, err := os.Stat(saved); err == nil {
			break
		}
	}
	close(sink.resume)
	if err := <-stopped; err != nil {
		t.Fatal(err)
	}
	got, err := os.ReadFile(saved)
	if err != nil || string(got) != shutdown.Saved {
		t.Fatalf("hangup handler wrote %q, want %q (error %v)", got, shutdown.Saved, err)
	}
	if screen, _ := c.GetSnapshot()["screen"].(string); !strings.Contains(screen, "closing") {
		t.Errorf("missing final output in %q", screen)
	}
}

// The reader may never resume. Unread output must not hold up reaping.
func TestStopBoundsTheWaitForOutput(t *testing.T) {
	c := makeConn(t, "/bin/sh", []string{"-c", "trap '' HUP; echo ready; echo unread; exec sleep 30"}, nil)
	sink := &heldPTYOutput{want: "ready", ready: make(chan struct{}), resume: make(chan struct{})}
	c.SetOutput(sink)
	if err := c.Start(t.Context()); err != nil {
		t.Fatal(err)
	}
	defer close(sink.resume)
	select {
	case <-sink.ready:
	case <-time.After(3 * time.Second):
		_ = c.Stop(t.Context())
		t.Fatal("program never became ready")
	}
	stopped := make(chan error, 1)
	go func() { stopped <- c.Stop(t.Context()) }()
	select {
	case err := <-stopped:
		if err != nil {
			t.Fatal(err)
		}
	case <-time.After(stopGraceWindow + 2*time.Second):
		t.Fatal("Stop waited for a stalled output sink")
	}
}
