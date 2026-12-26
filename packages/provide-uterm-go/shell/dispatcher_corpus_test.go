//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package shell

import (
	"context"
	"encoding/json"
	"os"
	"reflect"
	"slices"
	"strings"
	"testing"
)

func decodeShellCorpus(t *testing.T, name string, into any) {
	t.Helper()
	raw, err := os.ReadFile("../../provide-uterm-ts/testdata/" + name + "_golden.json")
	if err != nil {
		t.Fatal(err)
	}
	if err := json.Unmarshal(raw, into); err != nil {
		t.Fatal(err)
	}
}

// bindings is an environment with nothing but its names.
type bindings struct{ Env }

func (bindings) Attrs() map[string]string {
	return map[string]string{"KV": "object", "SESSIONS": "object"}
}

// TestDispatcherCorpus replays dispatcher_golden: where a line goes, and what one
// that goes nowhere is told.
func TestDispatcherCorpus(t *testing.T) {
	var corpus struct {
		Prompt, Help string
		CommandHelp  map[string]string `json:"command_help"`
		Lines        []struct {
			Name, Line string
			Output     []string
		}
		Env []struct {
			Name         string
			Keys, Output []string
		}
		Registry []struct {
			Name, Stored, Line string
			Output             []string
		}
		Kills []struct {
			Name, Line    string
			Ended         any
			Asked, Output []string
		}
		Listings []struct {
			Name, Line   string
			Sessions     []map[string]any
			Keys, Output []string
		}
	}
	decodeShellCorpus(t, "dispatcher", &corpus)
	if len(corpus.Lines) == 0 || len(corpus.Env) == 0 || len(corpus.Registry) == 0 ||
		len(corpus.Kills) == 0 || len(corpus.Listings) == 0 {
		t.Fatal("no rows")
	}
	// Go reads pictures of less kinds, and without another package.
	pictures := strings.NewReplacer(", GIF, APNG, WebP, BMP, TIFF, and more.", ", GIF and APNG.",
		"  Requires: pip install 'provide-uterm[emulator]'\r\n", "")
	corpus.CommandHelp["render"] = pictures.Replace(corpus.CommandHelp["render"])
	if corpus.Prompt != Prompt || corpus.Help != helpText || !reflect.DeepEqual(corpus.CommandHelp, commandHelp) {
		t.Errorf("the help is\n%q\n%q", helpText, commandHelp)
	}
	for _, row := range corpus.Lines {
		for i := range row.Output {
			row.Output[i] = pictures.Replace(row.Output[i])
		}
		if got := NewCommandDispatcher(nil).Dispatch(t.Context(), row.Line); !slices.Equal(got.Text, row.Output) {
			t.Errorf("%s: %q, want %q", row.Name, got.Text, row.Output)
		}
	}
	for _, row := range corpus.Env {
		ctx := &Context{Values: map[string]any{}}
		for _, key := range row.Keys {
			if key == "env" {
				ctx.Env = bindings{}
			}
			ctx.Values[key] = nil
		}
		if got := NewCommandDispatcher(ctx).Dispatch(t.Context(), "env"); !slices.Equal(got.Text, row.Output) {
			t.Errorf("%s: %q, want %q", row.Name, got.Text, row.Output)
		}
	}
	for _, row := range corpus.Registry {
		stored := &fakeKV{values: map[string]string{"session:s1": row.Stored}}
		ctx := &Context{Env: &fakeEnv{registry: stored}}
		if got := NewCommandDispatcher(ctx).Dispatch(t.Context(), row.Line); !slices.Equal(got.Text, row.Output) {
			t.Errorf("%s: %q, want %q", row.Name, got.Text, row.Output)
		}
	}
	for _, row := range corpus.Kills {
		asked := []string{}
		ctx := &Context{EndSession: func(_ context.Context, id string) (bool, error) {
			asked = append(asked, id)
			if said, failed := row.Ended.(string); failed {
				return false, errString(said)
			}
			return row.Ended == true, nil
		}}
		got := NewCommandDispatcher(ctx).Dispatch(t.Context(), row.Line)
		if !slices.Equal(got.Text, row.Output) || !slices.Equal(asked, row.Asked) {
			t.Errorf("%s: %q, asked %q, want %q", row.Name, got.Text, asked, row.Output)
		}
	}
	for _, row := range corpus.Listings {
		ctx := &Context{
			Env:            &fakeEnv{registry: &fakeKV{names: row.Keys}},
			ListKVSessions: func(context.Context) ([]map[string]any, error) { return row.Sessions, nil },
		}
		if got := NewCommandDispatcher(ctx).Dispatch(t.Context(), row.Line); !slices.Equal(got.Text, row.Output) {
			t.Errorf("%s: %q, want %q", row.Name, got.Text, row.Output)
		}
	}
}

// TestShellOutputCorpus replays shelloutput_golden: how what a command says looks.
func TestShellOutputCorpus(t *testing.T) {
	var corpus struct {
		Banner, Prompt string
		ClearScreen    string `json:"clear_screen"`
		KV             []struct {
			Name, Key, Value, Line string
			Width                  int
		}
		Messages []struct{ Name, Text, Error, Heading, Info, Success string }
		Tables   []struct {
			Name, Table string
			Headers     []string
			Rows        [][]string
		}
	}
	decodeShellCorpus(t, "shelloutput", &corpus)
	if len(corpus.KV) == 0 || len(corpus.Messages) == 0 || len(corpus.Tables) == 0 {
		t.Fatal("no rows")
	}
	check := func(name, got, want string) {
		t.Helper()
		if got != want {
			t.Errorf("%s: %q, want %q", name, got, want)
		}
	}
	check("banner", Banner, corpus.Banner)
	check("prompt", Prompt, corpus.Prompt)
	check("clear", ClearScreen, corpus.ClearScreen)
	for _, row := range corpus.KV {
		check(row.Name, FmtKV(row.Key, row.Value, row.Width), row.Line)
	}
	for _, row := range corpus.Messages {
		check(row.Name, ErrorMsg(row.Text), row.Error)
		check(row.Name, Heading(row.Text), row.Heading)
		check(row.Name, InfoMsg(row.Text), row.Info)
		check(row.Name, SuccessMsg(row.Text), row.Success)
	}
	for _, row := range corpus.Tables {
		check(row.Name, FmtTable(row.Rows, row.Headers), row.Table)
	}
}
