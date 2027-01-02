//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package cli

import (
	"strings"
	"testing"

	"charm.land/lipgloss/v2"
	"github.com/charmbracelet/x/ansi"
)

// TestWatchViewGolden pins the horizontal-layout render for a known model state.
// Lip Gloss v2 emits styling directly. Include the exact bold and reset
// sequences in the title and header alongside the original plain text.
func TestWatchViewGolden(t *testing.T) {
	m := newWatchModel("tunXYZ", "horizontal")
	m.connected = true
	st := 200
	dur := 12.0
	m.exchanges = []*exchange{
		{reqID: "1", method: "GET", url: "/api/health", status: &st, statusText: "OK", durationMs: &dur, resBodySize: 2048,
			reqHeaders: map[string]string{"Host": "x"}, resHeaders: map[string]string{"Content-Type": "text/plain"}},
		{reqID: "2", method: "POST", url: "/api/data"},
	}

	view := m.View()
	if !view.AltScreen {
		t.Fatal("watch lost its alternate screen")
	}
	got := view.Content
	want := strings.Join([]string{
		"\x1b[1muterm watch — tunXYZ" + ansi.ResetStyle,
		"\x1b[1m  Method  URL                                      Status Dur      Size    " + ansi.ResetStyle,
		"> GET     /api/health                              200    12ms     2.0KB   ",
		"  POST    /api/data                                ...    -        -       ",
		"",
		"GET /api/health",
		"200 OK — 12ms",
		"",
		"Request Headers",
		"  Host: x",
		"",
		"Response Headers",
		"  Content-Type: text/plain",
		" tunXYZ  Connected  2 requests  layout=horizontal  filter=ALL  [l]ayout [f]ilter [q]uit",
	}, "\n")
	if got != want {
		t.Errorf("golden mismatch:\n--- got ---\n%q\n--- want ---\n%q", got, want)
	}
}

func TestWatchViewEmpty(t *testing.T) {
	m := newWatchModel("t", "horizontal")
	v := m.View().Content
	if !strings.Contains(v, "(no requests)") || !strings.Contains(v, "Disconnected") {
		t.Errorf("empty view:\n%s", v)
	}
}

func TestWatchViewQuitting(t *testing.T) {
	m := newWatchModel("t", "horizontal")
	m.quitting = true
	if m.View().Content != "" {
		t.Error("quitting view should be empty")
	}
}

func TestTruncate(t *testing.T) {
	if got := truncate("short", 40); got != "short" {
		t.Errorf("got %q", got)
	}
	if got := truncate("abcdef", 4); got != "abc…" {
		t.Errorf("got %q", got)
	}
	if got := truncate("éßçñ", 4); got != "éßçñ" {
		t.Errorf("got %q", got)
	}
	if got := truncate("éßçñü", 4); got != "éßç…" {
		t.Errorf("got %q", got)
	}
	if got := truncate("ab", 1); got != "a" {
		t.Errorf("got %q", got)
	}
}

// In the vertical layout the details are beside the requests, however wide the window is.
func TestWatchViewBeside(t *testing.T) {
	m := newWatchModel("t", "vertical")
	m.endedBecause = "signed out"
	m.handleFrame(map[string]any{"type": "http_req", "id": "1", "method": "GET", "url": "/" + strings.Repeat("long", 20)})
	for _, width := range []int{120, 80, 20} {
		m.width, m.height = width, 8
		lines := strings.Split(m.View().Content, "\n")
		if len(lines) > m.height {
			t.Errorf("%d lines in a window of %d", len(lines), m.height)
		}
		if width == 20 {
			continue
		}
		if !strings.Contains(lines[2], "> GET") || !strings.Contains(lines[1], "GET") ||
			lipgloss.Width(lines[2]) > width || !strings.Contains(lines[len(lines)-1], "Disconnected: signed out") {
			t.Errorf("%d wide:\n%s", width, strings.Join(lines, "\n"))
		}
	}
}

// In the modal layout the requests are alone until one is opened.
func TestWatchViewModal(t *testing.T) {
	m := newWatchModel("t", "modal")
	m.handleFrame(map[string]any{"type": "http_req", "id": "1", "method": "GET", "url": "/x"})
	if v := m.View().Content; !strings.Contains(v, "> GET     /x") || strings.Contains(v, "GET /x") {
		t.Errorf("closed:\n%s", v)
	}
	m.showDetail = true
	if v := m.View().Content; !strings.Contains(v, "GET /x") {
		t.Errorf("open:\n%s", v)
	}
}
