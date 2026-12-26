//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package annotation

import (
	"encoding/json"
	"maps"
	"math"
	"os"
	"slices"
	"strings"
	"testing"
	"time"
)

// Differential test: replay the Python-built corpus through the Go port and
// assert byte-identical decisions. The golden is produced by
// scratchpad/dump_annotation_differential.py and committed under testdata/.

type diffChunk struct {
	EventType string `json:"event_type"`
	Text      string `json:"text"`
	Seq       int    `json:"seq"`
}

type diffGolden struct {
	DetectCases []struct {
		EventType   string           `json:"event_type"`
		Text        string           `json:"text"`
		Seq         int              `json:"seq"`
		Annotations []map[string]any `json:"annotations"`
		MaxEnd      int              `json:"max_end"`
	} `json:"detect_cases"`
	StreamCases []struct {
		MaxCarry int                `json:"max_carry"`
		Chunks   []diffChunk        `json:"chunks"`
		Outputs  [][]map[string]any `json:"outputs"`
	} `json:"stream_cases"`
	Masks struct {
		Marker   string   `json:"marker"`
		Patterns []string `json:"patterns"`
		Cases    []struct {
			Text   string `json:"text"`
			Masked string `json:"masked"`
		} `json:"cases"`
	} `json:"masks"`
}

func loadAnnotationGolden(t *testing.T) diffGolden {
	t.Helper()
	data, err := os.ReadFile("testdata/differential_golden.json")
	if err != nil {
		t.Fatalf("read golden: %v", err)
	}
	var g diffGolden
	if err := json.Unmarshal(data, &g); err != nil {
		t.Fatalf("parse golden: %v", err)
	}
	return g
}

func canonicalJSON(t *testing.T, v any) string {
	t.Helper()
	b, err := json.Marshal(v)
	if err != nil {
		t.Fatalf("marshal: %v", err)
	}
	return string(b)
}

// annsToDicts converts a (possibly nil) slice of annotations into a non-nil
// slice of dicts so the JSON encoding matches Python's list-of-dicts ([] not
// null) for the empty case.
func annsToDicts(anns []Annotation) []map[string]any {
	out := make([]map[string]any, 0, len(anns))
	for _, a := range anns {
		out = append(out, a.ToDict())
	}
	return out
}

func TestDifferentialDetect(t *testing.T) {
	g := loadAnnotationGolden(t)
	if len(g.DetectCases) == 0 {
		t.Fatal("no detect cases in golden")
	}
	det := NewPatternDetector(nil)
	for _, c := range g.DetectCases {
		anns, maxEnd := det.Scan(c.EventType, c.Text, c.Seq)
		if maxEnd != c.MaxEnd {
			t.Errorf("max_end mismatch for %q: got %d want %d", c.Text, maxEnd, c.MaxEnd)
		}
		got := canonicalJSON(t, annsToDicts(anns))
		want := canonicalJSON(t, ensureNonNil(c.Annotations))
		if got != want {
			t.Errorf("annotation mismatch for %q\n got: %s\nwant: %s", c.Text, got, want)
		}
	}
}

func TestDifferentialStreaming(t *testing.T) {
	g := loadAnnotationGolden(t)
	if len(g.StreamCases) == 0 {
		t.Fatal("no stream cases in golden")
	}
	for ci, c := range g.StreamCases {
		sd := NewStreamingDetector(NewPatternDetector(nil), c.MaxCarry)
		for i, chunk := range c.Chunks {
			out := sd.Detect(chunk.EventType, chunk.Text, chunk.Seq)
			got := canonicalJSON(t, annsToDicts(out))
			want := canonicalJSON(t, ensureNonNil(c.Outputs[i]))
			if got != want {
				t.Errorf("stream case %d chunk %d mismatch\n got: %s\nwant: %s", ci, i, got, want)
			}
		}
	}
}

// TestDifferentialMasks pins the masking rule to the reference: the marker, the
// pattern strings byte for byte and in order, and what they make of each case.
func TestDifferentialMasks(t *testing.T) {
	g := loadAnnotationGolden(t)
	if g.Masks.Marker != SecretMarker {
		t.Errorf("marker: got %q want %q", SecretMarker, g.Masks.Marker)
	}
	if canonicalJSON(t, SecretMaskPatterns) != canonicalJSON(t, g.Masks.Patterns) {
		t.Errorf("patterns differ from the reference\n got: %q\nwant: %q", SecretMaskPatterns, g.Masks.Patterns)
	}
	if len(g.Masks.Cases) == 0 {
		t.Fatal("no mask cases in golden")
	}
	for _, c := range g.Masks.Cases {
		if got := MaskSecrets(c.Text); got != c.Masked {
			t.Errorf("MaskSecrets(%q) = %q, want %q", c.Text, got, c.Masked)
		}
	}
}

// TestAnnotationCorpus replays the corpus that all ports share: the rules that ship, and
// what they find in a chunk and in a stream of them.
func TestAnnotationCorpus(t *testing.T) {
	raw, err := os.ReadFile("../../provide-uterm-ts/testdata/annotation_golden.json")
	if err != nil {
		t.Fatal(err)
	}
	var corpus struct {
		Rules []map[string]any
		Scans []struct {
			Name, Text  string
			EventType   string `json:"event_type"`
			MatchEnd    int    `json:"match_end"`
			Annotations []map[string]any
		}
		Streams []struct {
			Name  string
			Steps []struct {
				Chunk       string
				Annotations []map[string]any
			}
		}
	}
	if err := json.Unmarshal(raw, &corpus); err != nil {
		t.Fatal(err)
	}
	if len(corpus.Rules) == 0 || len(corpus.Scans) == 0 || len(corpus.Streams) == 0 {
		t.Fatal("a section is empty")
	}
	shipped := []map[string]any{}
	for _, rule := range BuiltinRules {
		shipped = append(shipped, map[string]any{
			"rule_id": rule.RuleID, "label": rule.Label, "pattern": rule.Pattern.String(), "severity": rule.Severity,
			"description_template": rule.DescriptionTemplate, "category": rule.Category,
			"event_types": slices.Sorted(maps.Keys(rule.EventTypes)),
		})
	}
	if got, want := canonicalJSON(t, shipped), canonicalJSON(t, corpus.Rules); got != want {
		t.Errorf("the rules are\n%s, want\n%s", got, want)
	}
	for _, scan := range corpus.Scans {
		found, end := NewPatternDetector(nil).Scan(scan.EventType, scan.Text, 7)
		if got, want := canonicalJSON(t, annsToDicts(found)), canonicalJSON(t, scan.Annotations); got != want || end != scan.MatchEnd {
			t.Errorf("%s: found %s to %d, want %s to %d", scan.Name, got, end, want, scan.MatchEnd)
		}
	}
	for _, stream := range corpus.Streams {
		detector := NewStreamingDetector(NewPatternDetector(nil), 0)
		for i, step := range stream.Steps {
			got, want := canonicalJSON(t, annsToDicts(detector.Detect("read", step.Chunk, i))), canonicalJSON(t, step.Annotations)
			if got != want {
				t.Errorf("%s, %d: found %s, want %s", stream.Name, i, got, want)
			}
		}
	}
}

// growth is how much longer do takes for four times the text: the least of what a few
// tries say, for a machine with other work to do makes one of them long.
func growth(do func(string), text string) float64 {
	quickest := func(text string) time.Duration {
		best := time.Hour
		for range 5 {
			began := time.Now()
			do(text)
			best = min(best, time.Since(began))
		}
		return best
	}
	least := math.Inf(1)
	for try := 0; try < 5 && least > 6; try++ {
		least = min(least, float64(quickest(strings.Repeat(text, 4)))/float64(quickest(text)))
	}
	return least
}

// What nearly is something to find, over and over, costs no more than its length.
func TestScansTakeAsLongAsTheTextIs(t *testing.T) {
	detector := NewPatternDetector(nil)
	for _, almost := range []string{"eyJ-", "eyJa.", "-----BEGIN PRIVATE KEY-----\n", "-----BEGIN A", "curl ", "wget ", "://a:", "ssh a", " -u"} { // pragma: allowlist secret
		text := strings.Repeat(almost, 1<<12/len(almost))
		for name, do := range map[string]func(string){
			"mask": func(text string) { MaskSecrets(text) },
			"scan": func(text string) { detector.Scan("read", text, 0) },
		} {
			if times := growth(do, text); times > 8 {
				t.Errorf("%s of %q: four times the text takes %.1f times as long", name, almost, times)
			}
		}
	}
}

func ensureNonNil(v []map[string]any) []map[string]any {
	if v == nil {
		return []map[string]any{}
	}
	return v
}
