//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package embed

import (
	"testing"

	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/sharedcorpus"
)

// TestEmbedTypesCorpus replays embedtypes_golden: which clients a filter takes, what an
// interceptor may answer, and what the telnet policy says.
func TestEmbedTypesCorpus(t *testing.T) {
	var corpus struct {
		Backpressure string `json:"default_backpressure"`
		Queue        int    `json:"default_queue_capacity"`
		Term         string `json:"default_terminal_type"`
		Window       []int  `json:"default_window_size"`
		Filters      []struct {
			Name        string
			ExcludeTags []string `json:"exclude_tags"`
			RequireAny  []string `json:"require_any_tag"`
			Tags        []string
			Result      bool
		}
		Actions  []string          `json:"intercept_actions"`
		Defaults map[string][2]any `json:"intercept_defaults"`
		Options  []struct {
			Name            string
			Command, Option byte
			Reply           []int
		}
		Subnegotiations []struct {
			Name      string
			Option    byte
			Body      []int
			Reply     []int
			WideReply []int `json:"wide_reply"`
		}
		Unencodable []int `json:"unencodable_terminal_type"`
		WideWindow  []int `json:"wide_window"`
	}
	sharedcorpus.Read(t, "embedtypes", &corpus)
	numbers := func(data []byte) []int {
		out := make([]int, len(data))
		for i, one := range data {
			out[i] = int(one)
		}
		return out
	}

	var plain DefaultTelnetPolicy
	cols, rows := plain.WindowSize()
	sharedcorpus.Same(t, "the defaults", []any{ClientMetadata{}.Backpressure == BackpressureDropOldest, plain.TerminalType(), []int{cols, rows}},
		[]any{corpus.Backpressure == "DROP_OLDEST", corpus.Term, corpus.Window})
	for _, row := range corpus.Filters {
		tags := map[string]struct{}{}
		for _, tag := range row.Tags {
			tags[tag] = struct{}{}
		}
		filter := ClientFilter{RequireAnyTag: row.RequireAny, ExcludeTags: row.ExcludeTags}
		if filter.Matches(ClientMetadata{Tags: tags}) != row.Result {
			t.Errorf("%s: want %t", row.Name, row.Result)
		}
	}
	results := map[string]InterceptResult{
		"pass": Pass(), "replace": Replace([]byte("xy")), "consume": Consume(), "defer": Defer(), "inject": Inject([]byte("z")),
	}
	got := map[string][2]any{}
	for name, result := range results {
		got[name] = [2]any{corpus.Actions[result.Action], nil}
		if result.Payload != nil {
			got[name] = [2]any{corpus.Actions[result.Action], numbers(result.Payload)}
		}
	}
	sharedcorpus.Same(t, "intercept_defaults", got, corpus.Defaults)

	wide := DefaultTelnetPolicy{Term: "xterm-256color", Cols: 1000, Rows: 300}
	for _, row := range corpus.Options {
		sharedcorpus.Same(t, row.Name, numbers(plain.OnOption(row.Command, row.Option)), row.Reply)
	}
	for _, row := range corpus.Subnegotiations {
		body := make([]byte, len(row.Body))
		for i, one := range row.Body {
			body[i] = byte(one)
		}
		sharedcorpus.Same(t, row.Name, [][]int{numbers(plain.OnSubnegotiation(row.Option, body)), numbers(wide.OnSubnegotiation(row.Option, body))},
			[][]int{row.Reply, row.WideReply})
	}
	sharedcorpus.Same(t, "wide_window", numbers(wide.OnSubnegotiation(31, nil)), corpus.WideWindow)
	sharedcorpus.Same(t, "unencodable_terminal_type",
		numbers(DefaultTelnetPolicy{Term: "xterm-é"}.OnSubnegotiation(24, []byte{1})), corpus.Unencodable)

	session, err := NewHub().CreateSession(Options{SessionID: "a"})
	if err != nil {
		t.Fatal(err)
	}
	client, err := session.AttachClient(ClientMetadata{ClientID: "one"})
	if err != nil || client.slot.cap != corpus.Queue {
		t.Errorf("a queue of %d, %v", client.slot.cap, err)
	}
}
