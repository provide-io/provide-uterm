//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package shell

import (
	"crypto/sha256"
	"encoding/hex"
	"encoding/json"
	"strings"
	"testing"
	"unicode/utf8"

	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/sharedcorpus"
)

// TestShellScreenCorpus replays ushellscreen_golden: what somebody sees who comes late.
func TestShellScreenCorpus(t *testing.T) {
	var corpus struct {
		Modes []struct {
			Configured, Welcome string
			SetBefore           *string `json:"set_before"`
		}
		Lines, Chars int
		Clear, Home  string
		Before       map[string]any
		Kept         []struct {
			Name   string
			Steps  [][2]string
			Made   [][2]json.RawMessage
			Length int
			SHA256 string
		}
		Sessions []struct {
			Name  string
			Steps []struct {
				Type, Screen string
				Clear        bool
			}
		}
	}
	sharedcorpus.Read(t, "ushellscreen", &corpus)
	sharedcorpus.Same(t, "how much is kept", []any{keptLines, keptChars, ClearScreen, home}, []any{corpus.Lines, corpus.Chars, corpus.Clear, corpus.Home})
	for _, row := range corpus.Kept {
		var kept keptScreen
		for _, step := range row.Steps {
			kept.add(step[0])
			sharedcorpus.Same(t, row.Name, kept.text, step[1])
		}
		for _, piece := range row.Made {
			var text string
			var times int
			if json.Unmarshal(piece[0], &text) != nil || json.Unmarshal(piece[1], &times) != nil {
				t.Fatalf("%s: %s", row.Name, piece)
			}
			kept.add(strings.Repeat(text, times))
		}
		if row.Made != nil {
			sum := sha256.Sum256([]byte(kept.text))
			sharedcorpus.Same(t, row.Name, []any{utf8.RuneCountInString(kept.text), hex.EncodeToString(sum[:])}, []any{row.Length, row.SHA256})
		}
	}

	sharedcorpus.Same(t, "startup modes", len(corpus.Modes), 4)
	for _, row := range corpus.Modes {
		c := NewUshellConnector("s1", ConnectorConfig{InputMode: row.Configured})
		c.Start()
		if row.SetBefore != nil {
			c.SetMode(*row.SetBefore)
		}
		welcome := c.PollMessages()
		c.Stop()
		sharedcorpus.Same(t, row.Configured+" at welcome", welcome[0]["input_mode"], row.Welcome)
	}
	before := NewUshellConnector("s1", ConnectorConfig{}).GetSnapshot()
	sharedcorpus.Same(t, "before", map[string]any{"screen": before["screen"], "cursor": before["cursor"]}, corpus.Before)
	for _, row := range corpus.Sessions {
		answered, typed := NewUshellConnector("s1", ConnectorConfig{}), NewUshellConnector("s1", ConnectorConfig{})
		for _, shell := range []*UshellConnector{answered, typed} {
			shell.Start()
			shell.PollMessages()
		}
		for i, step := range row.Steps {
			if step.Clear {
				answered.Clear()
				typed.Clear()
			} else {
				answered.HandleInput(t.Context(), step.Type)
				was := typed.GetSnapshot()["screen"]
				typed.Type(t.Context(), step.Type)
				sharedcorpus.Same(t, row.Name+": what waits is still to come", typed.GetSnapshot()["screen"], was)
				typed.PollMessages()
			}
			for _, shell := range []*UshellConnector{answered, typed} {
				if got := shell.GetSnapshot()["screen"]; got != step.Screen {
					t.Errorf("%s: step %d: %q, want %q", row.Name, i, got, step.Screen)
				}
			}
		}
	}
}
