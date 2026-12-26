//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package deckmux

import (
	"testing"

	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/sharedcorpus"
)

// TestNamesCorpus replays deckmux_names_golden: what somebody is called without a name,
// in which color, and where they stand at the edge.
func TestNamesCorpus(t *testing.T) {
	var corpus struct {
		Adjectives, Animals, Colors []string
		Names                       []struct {
			ConnectionID          string `json:"connection_id"`
			Color, Initials, Name string
			Hash                  string
		}
		ColorWalk []struct {
			Name, Color string
			Taken       []string
		} `json:"color_walk"`
		Initials []struct{ Name, Display, Initials string }
		Edge     []struct {
			Name     string
			Scroll   int     `json:"scroll_top_line"`
			Visible  int     `json:"visible_lines"`
			Total    int     `json:"total_lines"`
			TopPct   float64 `json:"top_pct"`
			HeightPc float64 `json:"height_pct"`
		}
		Positions []struct {
			Name     string
			Line     int
			Total    int `json:"total_lines"`
			Position float64
		}
		Centers []struct {
			Name            string
			ScrollTop       int `json:"scroll_top"`
			Visible, Center int
			VisibleLines    int `json:"visible_lines"`
		}
	}
	sharedcorpus.Read(t, "deckmux_names", &corpus)
	sharedcorpus.Same(t, "adjectives", adjectives, corpus.Adjectives)
	sharedcorpus.Same(t, "animals", animals, corpus.Animals)
	sharedcorpus.Same(t, "colors", colors, corpus.Colors)
	for _, row := range corpus.Names {
		name := GenerateName(row.ConnectionID)
		got := []string{name, GenerateColor(row.ConnectionID, nil), GenerateInitials(name), hashInt(row.ConnectionID).String()}
		sharedcorpus.Same(t, row.ConnectionID, got, []string{row.Name, row.Color, row.Initials, row.Hash})
	}
	for _, row := range corpus.ColorWalk {
		taken := map[string]struct{}{}
		for _, color := range row.Taken {
			taken[color] = struct{}{}
		}
		sharedcorpus.Same(t, row.Name, GenerateColor("conn-1", taken), row.Color)
	}
	for _, row := range corpus.Initials {
		sharedcorpus.Same(t, row.Name, GenerateInitials(row.Display), row.Initials)
	}
	for _, row := range corpus.Edge {
		top, height := ViewportToEdgeRange(row.Scroll, row.Visible, row.Total)
		sharedcorpus.Same(t, row.Name, []float64{top, height}, []float64{row.TopPct, row.HeightPc})
	}
	for _, row := range corpus.Positions {
		sharedcorpus.Same(t, row.Name, LineToEdgePosition(row.Line, row.Total), row.Position)
	}
	for _, row := range corpus.Centers {
		sharedcorpus.Same(t, row.Name, ScrollCenterLine(row.ScrollTop, row.VisibleLines), row.Center)
	}
}

// TestTransferCorpus replays deckmux_transfer_golden: what waits of somebody's keys, and
// when the control goes to them.
func TestTransferCorpus(t *testing.T) {
	const window = 30 // as the reference has it without a word about it
	fresh := func() *TransferManager { return NewTransferManager(window, "") }
	var corpus struct {
		Auto []struct {
			Name           string
			Idle           float64
			Queued         []string
			Warn, Transfer bool
		}
		Queues []struct {
			Name             string
			Chunks, Displays []string
			RawLength        int    `json:"raw_length"`
			RawTail          string `json:"raw_tail"`
			AfterFlush       string `json:"after_flush"`
		}
		Modes, Settings map[string]any
		WarningSequence map[string]any `json:"warning_sequence"`
	}
	sharedcorpus.Read(t, "deckmux_transfer", &corpus)
	for _, row := range corpus.Auto {
		warn, transfer := fresh().CheckAutoTransfer(row.Idle, row.Queued)
		sharedcorpus.Same(t, row.Name, []bool{warn, transfer}, []bool{row.Warn, row.Transfer})
	}
	for _, row := range corpus.Queues {
		manager, displays := fresh(), []string{}
		for _, chunk := range row.Chunks {
			displays = append(displays, manager.QueueKeystroke("u2", chunk))
		}
		raw := manager.FlushQueue("u2")
		sharedcorpus.Same(t, row.Name, []any{displays, len(raw), raw[max(0, len(raw)-8):], manager.GetQueueDisplay("u2")},
			[]any{row.Displays, row.RawLength, row.RawTail, row.AfterFlush})
	}

	u2 := []string{"u2"}
	asked := func(manager *TransferManager, idle float64, queued ...string) []bool {
		warn, transfer := manager.CheckAutoTransfer(idle, queued)
		return []bool{warn, transfer}
	}
	manager, emptied, cycled := fresh(), fresh(), fresh()
	got := map[string]any{"first": asked(manager, 25, u2...), "second": asked(manager, 26, u2...)}
	manager.ResetWarning()
	got["after_reset"] = asked(manager, 27, u2...)
	asked(emptied, 25, u2...)
	asked(emptied, 25)
	got["after_empty_queue"] = asked(emptied, 25, u2...)
	asked(cycled, 25, u2...)
	asked(cycled, 45, u2...)
	got["after_transfer"] = asked(cycled, 25, u2...)
	sharedcorpus.Same(t, "warning_sequence", got, corpus.WarningSequence)

	display, replay, other := NewTransferManager(window, "display"), NewTransferManager(window, "replay"), NewTransferManager(window, "replay")
	display.QueueKeystroke("u2", "ls\r")
	replay.QueueKeystroke("u2", "ls\r")
	other.QueueKeystroke("u3", "rm -rf /\r")
	sharedcorpus.Same(t, "modes", map[string]any{
		"display":                      display.BuildTransferMessage("u1", "u2", "handover"),
		"display_queue_after":          display.GetQueueDisplay("u2"),
		"replay":                       replay.BuildTransferMessage("u1", "u2", "handover"),
		"replay_queue_after":           replay.GetQueueDisplay("u2"),
		"empty":                        fresh().BuildTransferMessage("u1", "u2", "auto_idle"),
		"someone_elses_queue":          other.BuildTransferMessage("u1", "u2", "handover"),
		"someone_elses_queue_survives": other.GetQueueDisplay("u3"),
	}, corpus.Modes)
	sharedcorpus.Same(t, "settings", map[string]any{
		"default_mode": fresh().QueueMode(), "default_enabled": fresh().AutoTransferEnabled(),
		"zero_disables":                  NewTransferManager(0, "").AutoTransferEnabled(),
		"negative_disables":              NewTransferManager(-1, "").AutoTransferEnabled(),
		"disabled_never_warns":           asked(NewTransferManager(0, ""), 1000, u2...),
		"short_window_warns_immediately": asked(NewTransferManager(5, ""), 0, u2...),
		"short_window_transfers":         asked(NewTransferManager(5, ""), 5, u2...),
		"max_queue_length":               MaxQueueLength, "warning_lead_s": 10,
	}, corpus.Settings)
}
