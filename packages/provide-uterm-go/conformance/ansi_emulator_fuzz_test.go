//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package conformance

import (
	"bytes"
	"encoding/base64"
	"encoding/json"
	"os"
	"path/filepath"
	"testing"

	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/ansi"
	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/emulator"
)

// Go-side replay of conformance/fuzz/ansi_emulator_fuzz.json, the second fuzz
// corpus conformance/fuzz/README.md documents: the pure string transforms, and
// the emulator's ordinary and hostile streams.

const ansiFuzzSchema = "provide-uterm/ansi-emulator-fuzz/1"

type ansiFuzzString struct {
	ID     string `json:"id"`
	InB64  string `json:"in_b64"`
	OutB64 string `json:"out_b64"`
}

type ansiFuzzScreen struct {
	ScreenB64        string         `json:"screen_b64"`
	Cursor           map[string]int `json:"cursor"`
	Cols             int            `json:"cols"`
	Rows             int            `json:"rows"`
	CursorAtEnd      bool           `json:"cursor_at_end"`
	HasTrailingSpace bool           `json:"has_trailing_space"`
	AnsiScreenB64    string         `json:"ansi_screen_b64"`
}

type ansiFuzzStream struct {
	ID              string         `json:"id"`
	ChunksB64       []string       `json:"chunks_b64"`
	Chunked         ansiFuzzScreen `json:"chunked"`
	Single          ansiFuzzScreen `json:"single"`
	ReceiveEncoding string         `json:"receive_encoding"`
	Note            string         `json:"note"`
}

type ansiFuzzCorpus struct {
	Schema   string `json:"schema"`
	Geometry struct {
		Cols int `json:"cols"`
		Rows int `json:"rows"`
	} `json:"geometry"`
	Counts           map[string]int   `json:"counts"`
	Normalize        []ansiFuzzString `json:"normalize"`
	Upgrade256       []ansiFuzzString `json:"upgrade_256"`
	UpgradeTruecolor []ansiFuzzString `json:"upgrade_truecolor"`
	Emulator         []ansiFuzzStream `json:"emulator"`
	Hostile          []ansiFuzzStream `json:"hostile"`
	Regressions      []ansiFuzzStream `json:"regressions"`
}

func loadANSIFuzz(t *testing.T) ansiFuzzCorpus {
	t.Helper()
	raw, err := os.ReadFile(filepath.Join("..", "..", "..", "conformance", "fuzz", "ansi_emulator_fuzz.json"))
	if err != nil {
		t.Fatal(err)
	}
	var corpus ansiFuzzCorpus
	if err := json.Unmarshal(raw, &corpus); err != nil {
		t.Fatal(err)
	}
	if corpus.Schema != ansiFuzzSchema {
		t.Fatalf("corpus schema = %q, want %q", corpus.Schema, ansiFuzzSchema)
	}
	return corpus
}

func unb64(t *testing.T, id, text string) []byte {
	t.Helper()
	raw, err := base64.StdEncoding.DecodeString(text)
	if err != nil {
		t.Fatalf("%s: %v", id, err)
	}
	return raw
}

func TestANSIFuzzStringTransforms(t *testing.T) {
	corpus := loadANSIFuzz(t)
	for _, family := range []struct {
		name      string
		cases     []ansiFuzzString
		transform func(string) string
	}{
		{"normalize", corpus.Normalize, ansi.NormalizeColors},
		{"upgrade_256", corpus.Upgrade256, func(s string) string { return ansi.UpgradeTo256(s, nil) }},
		{"upgrade_truecolor", corpus.UpgradeTruecolor, func(s string) string { return ansi.UpgradeToTruecolor(s, nil) }},
	} {
		if n := len(family.cases); n == 0 || n != corpus.Counts[family.name] {
			t.Errorf("%s: %d cases, the corpus declares %d", family.name, n, corpus.Counts[family.name])
		}
		for _, c := range family.cases {
			got := family.transform(string(unb64(t, c.ID, c.InB64)))
			if want := string(unb64(t, c.ID, c.OutB64)); got != want {
				t.Errorf("%s:\n  go:     %q\n  python: %q", c.ID, got, want)
			}
		}
	}
}

func TestANSIFuzzEmulatorStreams(t *testing.T) {
	corpus := loadANSIFuzz(t)
	for _, family := range []struct {
		name  string
		cases []ansiFuzzStream
	}{
		{"emulator", corpus.Emulator},
		{"hostile", corpus.Hostile},
		{"regressions", corpus.Regressions},
	} {
		if n := len(family.cases); n == 0 || n != corpus.Counts[family.name] {
			t.Errorf("%s: %d cases, the corpus declares %d", family.name, n, corpus.Counts[family.name])
		}
		for _, c := range family.cases {
			encoding := emulator.CP437
			if c.ReceiveEncoding == "utf-8" {
				encoding = emulator.UTF8
			} else if c.ReceiveEncoding != "" {
				t.Fatalf("%s: unknown receive_encoding %q", c.ID, c.ReceiveEncoding)
			}
			chunks := make([][]byte, len(c.ChunksB64))
			for i, chunk := range c.ChunksB64 {
				chunks[i] = unb64(t, c.ID, chunk)
			}
			replay := func(drive string, chunks [][]byte, want ansiFuzzScreen) {
				emu := emulator.NewWithEncoding(corpus.Geometry.Cols, corpus.Geometry.Rows, "", encoding)
				for _, chunk := range chunks {
					emu.Process(chunk)
				}
				checkANSIFuzzScreen(t, c.ID+" "+drive+" "+c.Note, emu, want)
			}
			replay("chunked", chunks, c.Chunked)
			replay("single", [][]byte{bytes.Join(chunks, nil)}, c.Single)
		}
	}
}

func checkANSIFuzzScreen(t *testing.T, label string, emu *emulator.TerminalEmulator, want ansiFuzzScreen) {
	t.Helper()
	snap := emu.GetSnapshot()
	if text := string(unb64(t, label, want.ScreenB64)); snap.Screen != text {
		t.Errorf("%s: screen\n  go:     %q\n  python: %q", label, snap.Screen, text)
	}
	if snap.Cursor.X != want.Cursor["x"] || snap.Cursor.Y != want.Cursor["y"] {
		t.Errorf("%s: cursor = %+v, Python %v", label, snap.Cursor, want.Cursor)
	}
	if snap.Cols != want.Cols || snap.Rows != want.Rows ||
		snap.CursorAtEnd != want.CursorAtEnd || snap.HasTrailingSpace != want.HasTrailingSpace {
		t.Errorf("%s: snapshot = %dx%d at end %v trailing %v, Python %+v",
			label, snap.Cols, snap.Rows, snap.CursorAtEnd, snap.HasTrailingSpace, want)
	}
	if text := string(unb64(t, label, want.AnsiScreenB64)); emu.ANSIScreen() != text {
		t.Errorf("%s: ansi screen\n  go:     %q\n  python: %q", label, emu.ANSIScreen(), text)
	}
}
