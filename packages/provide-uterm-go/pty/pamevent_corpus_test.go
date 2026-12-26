//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package pty

import (
	"context"
	"testing"

	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/sharedcorpus"
)

// TestPamEventCorpus replays pamevent_golden: what a line on the login socket says.
func TestPamEventCorpus(t *testing.T) {
	type event struct {
		Event         string  `json:"event"`
		Username      string  `json:"username"`
		TTY           string  `json:"tty"`
		PID           int     `json:"pid"`
		Mode          string  `json:"mode"`
		CaptureSocket *string `json:"capture_socket"`
	}
	var corpus struct {
		Lines []struct {
			Name, Line string
			Event      *event
		}
	}
	sharedcorpus.Read(t, "pamevent", &corpus)
	if len(corpus.Lines) == 0 {
		t.Fatal("no rows")
	}
	for _, row := range corpus.Lines {
		line := []byte(row.Line)
		if row.Name == "bytes that are not valid UTF-8" {
			line = line[:0]
			for _, char := range row.Line {
				line = append(line, byte(char))
			}
		}
		parsed, ok := ParsePamEvent(context.Background(), line)
		var got *event
		if ok {
			got = &event{Event: parsed.Event, Username: parsed.Username, TTY: parsed.TTY, PID: parsed.PID, Mode: parsed.Mode}
			if parsed.CaptureSocket != "" {
				got.CaptureSocket = &parsed.CaptureSocket
			}
		}
		sharedcorpus.Same(t, row.Name, got, row.Event)
	}
}
