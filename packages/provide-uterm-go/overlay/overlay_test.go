//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package overlay

import (
	"encoding/hex"
	"encoding/json"
	"os"
	"path/filepath"
	"testing"

	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/sharedcorpus"
)

func TestLocalOverlay(t *testing.T) {
	var spec struct {
		Prompt, Draw, Repaint string
		Cols                  int
		Invalid               [][]any
		Cases                 []struct {
			Name, Key string
			Hex       []*string
		}
	}
	data, err := os.ReadFile(filepath.Join(sharedcorpus.RepoRoot(t), "spec", "local_overlay.json"))
	if err != nil {
		t.Fatal(err)
	}
	if err = json.Unmarshal(data, &spec); err != nil {
		t.Fatal(err)
	}
	for _, pair := range spec.Invalid {
		if _, err := NewLocalOverlay(pair[0].(string), int(pair[1].(float64))); err == nil {
			t.Fatalf("accepted %q", pair)
		}
	}
	if _, err := NewLocalOverlay("\xff", 5); err == nil {
		t.Fatal("accepted invalid text")
	}
	for _, row := range spec.Cases {
		t.Run(row.Name, func(t *testing.T) {
			o, err := NewLocalOverlay(spec.Prompt, spec.Cols)
			if err != nil {
				t.Fatal(err)
			}
			for i, chunk := range row.Hex {
				if draw := o.Draw(); draw != spec.Draw {
					t.Fatalf("draw %q", draw)
				}
				var event OverlayEvent
				if chunk == nil {
					event = o.Cancel()
				} else {
					data, err := hex.DecodeString(*chunk)
					if err != nil {
						t.Fatal(err)
					}
					event = o.Feed(data)
				}
				want := OverlayEvent{Kind: "pending"}
				if i == len(row.Hex)-1 {
					want = OverlayEvent{Kind: "cancelled"}
					if row.Key != "" {
						want = OverlayEvent{Kind: "key", Key: row.Key}
					}
				}
				if event != want {
					t.Fatalf("got %+v, want %+v", event, want)
				}
			}
			if o.Draw() != "" || o.Feed([]byte("y")).Kind != "cancelled" {
				t.Fatal("overlay reopened")
			}
			if o.Restore(spec.Repaint) != spec.Repaint || o.Restore("stale") != "" {
				t.Fatal("repaint not returned exactly once")
			}
		})
	}
}
