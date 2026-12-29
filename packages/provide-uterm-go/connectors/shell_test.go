//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package connectors

import (
	"encoding/json"
	"errors"
	"os"
	"reflect"
	"strings"
	"syscall"
	"testing"
	"time"
)

type shellCorpus struct {
	SessionID   string `json:"session_id"`
	DisplayName string `json:"display_name"`
	Config      map[string]any
	Registry    struct {
		UnknownType string `json:"unknown_type"`
	}
	Lifecycle struct {
		InitialSnapshot map[string]any   `json:"initial_snapshot"`
		InitialAnalysis string           `json:"initial_analysis"`
		Cleared         []map[string]any `json:"cleared"`
		Hijack          []map[string]any `json:"set_mode_hijack"`
		InvalidMode     string           `json:"set_mode_invalid"`
	}
	Script []struct {
		Name, Kind, Payload, Analysis string
		Connected                     bool
		Messages                      []map[string]any
	}
}

// timeless is frames as the corpus has them, which says no time.
func timeless(t *testing.T, frames ...map[string]any) []map[string]any {
	t.Helper()
	raw, err := json.Marshal(frames)
	if err != nil {
		t.Fatal(err)
	}
	var out []map[string]any
	if err := json.Unmarshal(raw, &out); err != nil {
		t.Fatal(err)
	}
	for _, frame := range out {
		if stamp, isNumber := frame["ts"].(float64); !isNumber || stamp <= 0 {
			t.Errorf("no time: %v", frame)
		}
		frame["ts"] = "<ts>"
	}
	return out
}

// TestShellCorpus replays connectors_golden: the demonstration, word for word.
func TestShellCorpus(t *testing.T) {
	var corpus shellCorpus
	raw, err := os.ReadFile("../../provide-uterm-ts/testdata/connectors_golden.json")
	if err != nil {
		t.Fatal(err)
	}
	if err := json.Unmarshal(raw, &corpus); err != nil {
		t.Fatal(err)
	}
	if len(corpus.Script) < 22 {
		t.Fatalf("%d steps", len(corpus.Script))
	}
	build := func() (Speaker, *[]map[string]any) {
		c, err := Build(corpus.SessionID, corpus.DisplayName, "shell", nil)
		if err != nil {
			t.Fatal(err)
		}
		said := &[]map[string]any{}
		speaker := c.(Speaker)
		speaker.Listen(func(frames []map[string]any) { *said = append(*said, frames...) })
		return speaker, said
	}
	c, said := build()
	if err := c.Start(t.Context()); err != nil {
		t.Fatal(err)
	}
	for _, step := range corpus.Script {
		*said = nil
		var err error
		if step.Kind == "input" {
			err = c.HandleInput(t.Context(), step.Payload)
		} else {
			err = c.HandleControl(step.Payload)
		}
		if err != nil {
			t.Fatalf("%s: %v", step.Name, err)
		}
		if got := timeless(t, *said...); !reflect.DeepEqual(got, step.Messages) {
			t.Errorf("%s\n got %v\nwant %v", step.Name, got, step.Messages)
		}
		if got := c.Analysis(); got != step.Analysis || c.IsConnected() != step.Connected {
			t.Errorf("%s: %t\n got %s\nwant %s", step.Name, c.IsConnected(), got, step.Analysis)
		}
	}
	if err := c.Stop(t.Context()); err != nil || c.IsConnected() {
		t.Errorf("stopped: %v", err)
	}

	c, said = build()
	if c.IsConnected() || c.Session() != nil {
		t.Error("connected before it is started")
	}
	want := corpus.Lifecycle
	if got := timeless(t, c.Frame())[0]; !reflect.DeepEqual(got, want.InitialSnapshot) || c.Analysis() != want.InitialAnalysis {
		t.Errorf("to begin with: %v\n%s", got, c.Analysis())
	}
	if shown := c.Snapshot(); shown.Screen != want.InitialSnapshot["screen"] || shown.ScreenHash != want.InitialSnapshot["screen_hash"] {
		t.Errorf("to begin with: %+v", shown)
	}
	if err := c.Clear(); err != nil || !reflect.DeepEqual(timeless(t, c.Frame()), want.Cleared) || !reflect.DeepEqual(timeless(t, *said...), want.Cleared) {
		t.Errorf("cleared: %v, %v", c.Frame(), err)
	}
	*said = nil
	if err := c.SetMode("hijack"); err != nil || !reflect.DeepEqual(timeless(t, *said...), want.Hijack) {
		t.Errorf("hijack: %v, %v", *said, err)
	}
	if err := c.SetMode("sideways"); err == nil || err.Error() != want.InvalidMode {
		t.Errorf("no such mode: %v", err)
	}

	for key, config := range map[string]map[string]any{
		"unknown_key": {"host": "x"}, "several_unknown_keys": {"zeta": 1, "alpha": 2},
	} {
		if _, err := Build("w1", "s", "shell", config); err == nil || err.Error() != corpus.Config[key] {
			t.Errorf("%s: %v", key, err)
		}
	}
	for mode, config := range map[string]map[string]any{
		"input_mode_default": {}, "input_mode_hijack": {"input_mode": "hijack"},
	} {
		c, err := Build("w1", "s", "shell", config)
		if err != nil || !strings.Contains(c.Analysis(), "input_mode: "+corpus.Config[mode].(string)+"\n") {
			t.Errorf("%s: %v", mode, err)
		}
	}
	if _, err := Build("w1", "s", "carrier-pigeon", nil); err == nil || err.Error() != corpus.Registry.UnknownType {
		t.Errorf("no such type: %v", err)
	}
}

// Only a pty session is a program's. Nothing that a shell session is given names one.
func TestAShellSessionStartsNoProgram(t *testing.T) {
	for _, key := range []string{"command", "args", "cwd", "env", "cols", "rows"} {
		if _, err := Build("s1", "S", "shell", map[string]any{key: "/bin/sh"}); err == nil {
			t.Errorf("%s is taken", key)
		}
	}
	t.Setenv("SHELL", "/bin/sh")
	c, err := Build("s1", "S", "shell", nil)
	if err != nil {
		t.Fatal(err)
	}
	if err := c.Start(t.Context()); err != nil {
		t.Fatal(err)
	}
	if err := c.HandleInput(t.Context(), "echo $((6*7)) `id`\r"); err != nil {
		t.Fatal(err)
	}
	// Who has no child at all is told so.
	if _, err := syscall.Wait4(-1, nil, syscall.WNOHANG, nil); !errors.Is(err, syscall.ECHILD) {
		t.Errorf("a program was started: %v", err)
	}
	if shown := c.Snapshot().Screen; !strings.Contains(shown, "session: session: received \"echo $((6*7)) `id`\"") || strings.Contains(shown, "42") {
		t.Errorf("the answer:\n%s", shown)
	}
	_ = c.Stop(t.Context())
}

// What changes the screen waits for whoever looks at it in step.
func TestNothingIsSaidInStep(t *testing.T) {
	for _, kind := range []string{"shell", "ushell"} {
		built, err := Build("s1", "S", kind, nil)
		if err != nil {
			t.Fatal(err)
		}
		c, said := built.(Speaker), make(chan struct{}, 8)
		if err := c.Start(t.Context()); err != nil {
			t.Fatal(err)
		}
		c.Listen(func([]map[string]any) { said <- struct{}{} })
		c.InStep(func() {
			before := c.Frame()["screen"]
			go func() { _ = c.SetMode("hijack") }()
			select {
			case <-said:
				t.Errorf("%s said something", kind)
			case <-time.After(20 * time.Millisecond):
			}
			if after := c.Frame()["screen"]; after != before {
				t.Errorf("%s shows %q, and then %q", kind, before, after)
			}
		})
		<-said
		if err := c.Stop(t.Context()); err != nil {
			t.Error(err)
		}
	}
}
