//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package pty

import (
	"context"
	"math"
	"net"
	"strings"
	"testing"
)

func runningCapture(t *testing.T) (*CaptureConnector, map[string]any) {
	t.Helper()
	config := map[string]any{"socket_path": shortSocketPath(t), "cols": 80, "rows": 24}
	c, err := NewCaptureConnector("s", "d", config)
	if err != nil {
		t.Fatal(err)
	}
	if err := c.Start(context.Background()); err != nil {
		t.Fatal(err)
	}
	t.Cleanup(func() { _ = c.Stop(context.Background()) })
	return c, config
}

func with(config map[string]any, changes map[string]any) map[string]any {
	out := map[string]any{}
	for _, m := range []map[string]any{config, changes} {
		for k, v := range m {
			out[k] = v
		}
	}
	return out
}

func TestARunningCaptureTakesItsKeystrokeSocketAndSize(t *testing.T) {
	c, config := runningCapture(t)
	client, server := net.Pipe()
	defer func() { _ = server.Close() }()
	c.stdinWriter = client
	applied, err := c.Reconfigure(with(config, map[string]any{
		"stdin_socket_path": "/run/keys.sock", "cols": "132", "rows": float64(43), "connect_timeout_s": "2.5",
	}))
	if !applied || err != nil {
		t.Fatalf("applied %v, %v", applied, err)
	}
	if c.stdinSocketPath != "/run/keys.sock" || c.configStdinSocketPath != "/run/keys.sock" || c.stdinWriter != nil {
		t.Errorf("keystrokes still go to %q (configured %q, open %v)", c.stdinSocketPath, c.configStdinSocketPath, c.stdinWriter != nil)
	}
	frames := c.PollMessages()
	if len(frames) != 1 || frames[0]["type"] != "snapshot" || frames[0]["cols"] != 132 || frames[0]["rows"] != 43 {
		t.Fatalf("the viewers are not told of the size: %v", frames)
	}
	if again := c.PollMessages(); again != nil {
		t.Errorf("told twice: %v", again)
	}
}

// The producer's size stands until the configured one changes.
func TestAnUnchangedConfiguredSizeDoesNotUndoTheProducers(t *testing.T) {
	c, config := runningCapture(t)
	c.SetSize(100, 30)
	if applied, err := c.Reconfigure(config); !applied || err != nil {
		t.Fatalf("applied %v, %v", applied, err)
	}
	if cols, rows := c.Size(); cols != 100 || rows != 30 {
		t.Errorf("size %dx%d", cols, rows)
	}
	// Asked for the size it already has, it redraws nothing.
	if applied, err := c.Reconfigure(with(config, map[string]any{"cols": 100, "rows": 30})); !applied || err != nil {
		t.Fatalf("applied %v, %v", applied, err)
	}
	if frames := c.PollMessages(); frames != nil {
		t.Errorf("redrawn: %v", frames)
	}
}

func TestAnotherCaptureSocketOrModeNeedsARestart(t *testing.T) {
	c, config := runningCapture(t)
	for _, change := range []map[string]any{
		{"socket_path": "/run/other.sock", "cols": 132},
		{"socket_mode": OwnerAndGroupSocketMode, "cols": 132},
	} {
		if applied, err := c.Reconfigure(with(config, change)); applied || err != nil {
			t.Errorf("%v: applied %v, %v", change, applied, err)
		}
	}
	if cols, _ := c.Size(); cols != 80 {
		t.Errorf("part of the change was applied: %d columns", cols)
	}
}

// A config the connector cannot use is refused whole, and by a start as well.
func TestAnUnusableCaptureConfigChangesNothing(t *testing.T) {
	c, config := runningCapture(t)
	for _, row := range []struct {
		change map[string]any
		want   string
	}{
		{map[string]any{"colour": "red"}, "unknown config keys for CaptureConnector: ['colour']"},
		{map[string]any{"cols": "wide"}, "invalid literal for int() with base 10: 'wide'"},
		{map[string]any{"rows": nil}, "int() argument must be a string, a bytes-like object or a real number, not 'NoneType'"},
		{map[string]any{"rows": []any{}}, "int() argument must be a string, a bytes-like object or a real number, not 'list'"},
		{map[string]any{"cols": math.NaN()}, "cannot convert float NaN to integer"},
		{map[string]any{"cols": math.Inf(1)}, "cannot convert float infinity to integer"},
		{map[string]any{"cols": 1e30}, "too large an integer: 1e+30"},
		{map[string]any{"connect_timeout_s": "soon"}, "could not convert string to float: 'soon'"},
		{map[string]any{"connect_timeout_s": map[string]any{}}, "float() argument must be a string or a real number, not 'dict'"},
		{map[string]any{"socket_mode": 511}, "capture socket mode must be 0o600 or 0o660, got: 0o777"},
	} {
		config := with(config, with(map[string]any{"cols": 132, "stdin_socket_path": "/run/keys.sock"}, row.change))
		if applied, err := c.Reconfigure(config); applied || err == nil || err.Error() != row.want {
			t.Errorf("%v: applied %v, %v, want %s", row.change, applied, err, row.want)
		}
		if _, err := NewCaptureConnector("s", "d", config); err == nil || err.Error() != row.want {
			t.Errorf("a start with %v: %v, want %s", row.change, err, row.want)
		}
	}
	if cols, _ := c.Size(); cols != 80 || c.stdinSocketPath != "" {
		t.Errorf("a refused config was applied: %d columns, %q", cols, c.stdinSocketPath)
	}
	if _, err := c.Reconfigure(map[string]any{}); err == nil || !strings.Contains(err.Error(), "requires 'socket_path'") {
		t.Errorf("no socket_path: %v", err)
	}
}

func TestNumbersAreReadAsTheReferenceReadsThem(t *testing.T) {
	for _, row := range []struct {
		value any
		whole int
		real  float64
	}{
		{7, 7, 7}, {int64(8), 8, 8}, {9.0, 9, 9}, {" 10 ", 10, 10}, {true, 1, 1}, {false, 0, 0},
	} {
		if whole, err := pyInt(row.value); whole != row.whole || err != nil {
			t.Errorf("int(%v) = %v, %v", row.value, whole, err)
		}
		if number, err := pyFloat(row.value); number != row.real || err != nil {
			t.Errorf("float(%v) = %v, %v", row.value, number, err)
		}
	}
}
