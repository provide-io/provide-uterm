//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package pty

import (
	"encoding/json"
	"io"
	"os"
	"reflect"
	"slices"
	"testing"
	"time"
	"unicode/utf8"
)

// decodePTYCorpus gives into what the shared corpus of the pty connector has.
func decodePTYCorpus(t *testing.T, into any) {
	t.Helper()
	raw, err := os.ReadFile("../../provide-uterm-ts/testdata/ptyconnector_golden.json")
	if err == nil {
		err = json.Unmarshal(raw, into)
	}
	if err != nil {
		t.Fatal(err)
	}
}

// asJSON gives frames as the corpus has them: without the time.
func asJSON(t *testing.T, frames []Frame) []map[string]any {
	t.Helper()
	out := []map[string]any{}
	raw, err := json.Marshal(frames)
	if err == nil && frames != nil {
		err = json.Unmarshal(raw, &out)
	}
	if err != nil {
		t.Fatal(err)
	}
	for _, frame := range out {
		delete(frame, "ts")
	}
	return out
}

// onAPipe is a connector whose terminal is a pipe that the test reads.
func onAPipe(t *testing.T, config map[string]any) (c *PTYConnector, typed *os.File) {
	t.Helper()
	config["command"] = "/bin/sh"
	c, err := NewPTYConnector("s", "S", config)
	if err != nil {
		t.Fatal(err)
	}
	r, w, err := os.Pipe()
	if err != nil {
		t.Fatal(err)
	}
	t.Cleanup(func() { _, _ = r.Close(), w.Close() })
	c.hasMaster(w)
	return c, r
}

// TestSessionsCorpus replays ptyconnector § sessions. Python reads when it is
// polled, this port all the time; so a poll here first hands over the read that
// Python's would do.
func TestSessionsCorpus(t *testing.T) {
	var corpus struct {
		Sessions []struct {
			Name   string
			Config map[string]any
			Chunks []*string // a byte each character; nil fails the read
			Steps  [][]string
			Log    []struct {
				Messages  []map[string]any
				Connected bool
				BufferLen int `json:"buffer_len"`
				Error     string
				Analysis  string
			}
		}
	}
	decodePTYCorpus(t, &corpus)
	for _, row := range corpus.Sessions {
		c, _ := onAPipe(t, row.Config)
		read := func() {
			var chunk string
			if len(row.Chunks) > 0 && row.Chunks[0] != nil {
				chunk = *row.Chunks[0]
			}
			if row.Chunks = row.Chunks[min(1, len(row.Chunks)):]; chunk == "" {
				c.connected = false // what readLoop makes of the end
				return
			}
			data := []byte{}
			for _, b := range chunk {
				data = append(data, byte(b))
			}
			c.feed(data)
		}
		for i, step := range row.Steps {
			var frames []Frame
			var err error
			analysis := ""
			switch step[0] {
			case "poll":
				if !c.flowPaused {
					read()
				}
				frames = c.PollMessages()
			case "control":
				frames = c.HandleControl(step[1])
			case "mode":
				frames, err = c.SetMode(step[1])
			case "clear":
				frames = c.Clear()
			case "snapshot":
				frames = []Frame{c.GetSnapshot()}
			case "analysis":
				analysis = c.GetAnalysis()
			default:
				t.Fatalf("%s: step %v", row.Name, step)
			}
			want := row.Log[i]
			switch {
			case want.Error != "":
				if err == nil || err.Error() != want.Error {
					t.Errorf("%s: step %d fails with %v, want %s", row.Name, i, err, want.Error)
				}
			case want.Analysis != "":
				if analysis != want.Analysis {
					t.Errorf("%s: %s\nwant %s", row.Name, analysis, want.Analysis)
				}
			case err != nil || c.connected != want.Connected || utf8.RuneCountInString(c.buffer) != want.BufferLen ||
				!reflect.DeepEqual(asJSON(t, frames), want.Messages):
				t.Errorf("%s: step %d %v: %.300v %t %d %v\nwant %.300v", row.Name, i, step,
					asJSON(t, frames), c.connected, utf8.RuneCountInString(c.buffer), err, want)
			}
		}
	}
}

// TestInputsCorpus replays ptyconnector § inputs.
func TestInputsCorpus(t *testing.T) {
	var corpus struct {
		Inputs []struct {
			Name       string
			Paused     bool
			WritesFail bool `json:"writes_fail"`
			Data       string
			Written    []string
			Messages   []map[string]any
			Connected  bool
		}
	}
	decodePTYCorpus(t, &corpus)
	for _, row := range corpus.Inputs {
		c, typed := onAPipe(t, map[string]any{})
		if row.Paused {
			c.HandleControl("pause")
		}
		// The keyboard stops typing before its disconnect callback runs.
		var disconnected chan struct{}
		if row.WritesFail {
			disconnected = make(chan struct{})
			gone := c.keyboard.gone
			c.keyboard.gone = func() {
				gone()
				close(disconnected)
			}
			_ = c.master.Close()
		}
		if got := asJSON(t, c.HandleInput(t.Context(), row.Data)); !reflect.DeepEqual(got, row.Messages) {
			t.Errorf("%s: %v, want %v", row.Name, got, row.Messages)
		}
		typedAll(t, c.keyboard)
		if disconnected != nil {
			select {
			case <-disconnected:
			case <-time.After(5 * time.Second):
				t.Fatalf("%s: disconnect callback did not finish", row.Name)
			}
		}
		if got := c.IsConnected(); got != row.Connected {
			t.Errorf("%s: connected %t", row.Name, got)
		}
		_ = c.master.Close()
		want := ""
		for _, data := range row.Written {
			want += data
		}
		if got, err := io.ReadAll(typed); err != nil || string(got) != want {
			t.Errorf("%s: wrote %q %v, want %q", row.Name, got, err, want)
		}
	}
}

// TestConfigsCorpus replays ptyconnector § configs.
func TestConfigsCorpus(t *testing.T) {
	var corpus struct {
		Configs []struct {
			Name    string
			Config  map[string]any
			Message string
			State   *struct {
				Cols, Rows int
				InputMode  string `json:"input_mode"`
				Args       []string
				Inject     bool
			}
		}
	}
	decodePTYCorpus(t, &corpus)
	for _, row := range corpus.Configs {
		c, err := NewPTYConnector("s", "S", row.Config)
		switch {
		case row.State == nil:
			if err == nil || err.Error() != row.Message {
				t.Errorf("%s: %v\nwant %s", row.Name, err, row.Message)
			}
		case err != nil:
			t.Errorf("%s: %v", row.Name, err)
		case c.cols != row.State.Cols || c.rows != row.State.Rows || c.inputMode != row.State.InputMode ||
			c.inject != row.State.Inject || !slices.Equal(c.args, row.State.Args) || c.IsConnected():
			t.Errorf("%s: %+v, want %+v", row.Name, c, *row.State)
		}
	}
}

// A size that is no number is refused, one that no terminal has is cut to fit.
func TestSizesThatNoTerminalHas(t *testing.T) {
	for _, side := range []string{"cols", "rows"} {
		_, err := NewPTYConnector("s", "S", map[string]any{"command": "/bin/sh", side: "wide"})
		if want := side + ": invalid literal for int() with base 10: 'wide'"; err == nil || err.Error() != want {
			t.Errorf("%v, want %s", err, want)
		}
	}
	c := makeConn(t, "/bin/sh", []string{"-c", "stty size; sleep 60"}, map[string]any{"cols": 70000, "rows": -1})
	if err := c.Start(t.Context()); err != nil {
		t.Fatal(err)
	}
	defer func() { _ = c.Stop(t.Context()) }()
	waitForScreen(t, c, "0 65535")
}

func TestWhatInjectMayBe(t *testing.T) {
	for _, no := range []any{nil, []any{}, map[string]any{}, 0.0} {
		if truthy(no) {
			t.Errorf("%v is true", no)
		}
	}
	for _, yes := range []any{[]any{0}, "0", -1} {
		if !truthy(yes) {
			t.Errorf("%v is false", yes)
		}
	}
}
