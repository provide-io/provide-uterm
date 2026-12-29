//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package hub

import (
	"strings"
	"testing"

	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/sharedcorpus"
)

func TestShareScreen(t *testing.T) {
	var corpus struct {
		Limit int
		Cases []struct {
			Name  string
			Steps []struct {
				Output           string
				Repeat           int
				Snapshot, Screen *string
				Replace, Close   bool
			}
		}
	}
	sharedcorpus.Read(t, "sharescreen", &corpus)
	if corpus.Limit != shareScreenChars || len(corpus.Cases) != 4 {
		t.Fatal("missing screen cases")
	}
	for _, row := range corpus.Cases {
		t.Run(row.Name, func(t *testing.T) {
			h := clocked(t, 100, 1, nil)
			attach := func() *fakeWorkerWS {
				ws := &fakeWorkerWS{}
				if _, err := h.RegisterWorkerWithTransport(bg(), "w", ws, true, h.NextArrival()); err != nil {
					t.Fatal(err)
				}
				return ws
			}
			ws := attach()
			printText := func(ws *fakeWorkerWS, text string) {
				if text == "" {
					return
				}
				if err := h.BroadcastShare(bg(), "w", ws, text, 100); err != nil {
					t.Fatal(err)
				}
			}
			events := 0
			for i, step := range row.Steps {
				switch {
				case step.Replace:
					old := ws
					ws = attach()
					printText(old, "stale")
					h.DeregisterWorker(bg(), "w", old)
				case step.Close:
					h.DeregisterWorker(bg(), "w", ws)
				case step.Snapshot != nil:
					h.CommitSnapshot("w", ws, map[string]any{"type": "snapshot", "screen": *step.Snapshot})
					events++
				default:
					printText(ws, strings.Repeat(step.Output, max(1, step.Repeat)))
				}
				state, err := h.RegisterBrowser(bg(), "w", newBrowserWS("late"), "viewer", false)
				if err != nil {
					t.Fatal(err)
				}
				snap, _ := state["initial_snapshot"].(map[string]any)
				if step.Screen == nil && snap != nil || step.Screen != nil && snap["screen"] != *step.Screen {
					t.Fatalf("wrong screen at step %d", i)
				}
				if len(h.registry.Get("w").Events) != events {
					t.Fatal("unexpected screen event")
				}
			}
		})
	}
}
