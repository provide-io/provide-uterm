//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package render

import (
	"testing"

	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/sharedcorpus"
)

// TestSegmentsCorpus replays segments_golden: the runs of one color that text is made of.
func TestSegmentsCorpus(t *testing.T) {
	type row struct {
		Name, Input string
		Segments    []struct {
			Text  string
			Color *string
			Bold  bool
		}
	}
	var corpus struct {
		Ansi, Tokens []row
		ColorNames   []string `json:"color_names"`
	}
	sharedcorpus.Read(t, "segments", &corpus)
	sharedcorpus.Same(t, "color_names", SegmentColorNames, corpus.ColorNames)
	replay := func(rows []row, split func(string) []Segment) {
		for _, row := range rows {
			want := []Segment{}
			for _, one := range row.Segments {
				segment := Segment{Text: one.Text, Bold: one.Bold}
				if one.Color != nil {
					segment.Color = *one.Color
				}
				want = append(want, segment)
			}
			sharedcorpus.Same(t, row.Name, append([]Segment{}, split(row.Input)...), want)
		}
	}
	replay(corpus.Ansi, ANSIToSegments)
	replay(corpus.Tokens, TokensToSegments)
}

// TestImageCorpus replays imagerender_golden: the colors of a picture's cells, in as many
// as a terminal has.
func TestImageCorpus(t *testing.T) {
	var corpus struct {
		Modes  []string
		Frames []struct {
			Name          string
			Width, Height int
			Rows          [][][4]uint8
		}
		Sgr []struct {
			Name   string
			Fg, Bg [3]int
		}
	}
	var texts struct{ Frames, Sgr []map[string]any }
	sharedcorpus.Read(t, "imagerender", &corpus)
	sharedcorpus.Read(t, "imagerender", &texts)
	functions := map[string]SGRFunc{"16": SGR16, "256": SGR256, "truecolor": SGRTruecolor}
	if len(corpus.Modes) != len(functions) {
		t.Errorf("modes: %v", corpus.Modes)
	}
	for _, mode := range corpus.Modes {
		sgr := functions[mode]
		for i, row := range corpus.Sgr {
			sharedcorpus.Same(t, row.Name+" in "+mode, sgr(RGB{row.Fg[0], row.Fg[1], row.Fg[2]}, RGB{row.Bg[0], row.Bg[1], row.Bg[2]}), texts.Sgr[i][mode])
		}
		for i, row := range corpus.Frames {
			pixel := func(x, y int) RGBA8 {
				of := row.Rows[y][x]
				return RGBA8{of[0], of[1], of[2], of[3]}
			}
			if want, recorded := texts.Frames[i][mode]; recorded { // not in 256
				sharedcorpus.Same(t, row.Name+" in "+mode, RenderFrame(pixel, row.Width, row.Height, sgr), want)
			}
		}
	}
}
