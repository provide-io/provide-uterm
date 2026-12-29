//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package bridge

import (
	"context"
	"encoding/json"
	"errors"
	"math"
	"net/http"
	"strings"
	"testing"
	"testing/synctest"
	"time"

	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/controlchannel"
	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/frames"
	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/sharedcorpus"
)

// negotiated is the version for that range, nil if there is none for both.
func negotiated(clientMin, clientMax int) *int {
	if selected, ok := NegotiateProtocolVersion(clientMin, clientMax); ok {
		return &selected
	}
	return nil
}

// TestContractsCorpus replays contracts_golden: the versions that two sides agree on, and
// the frames that both know. The words for a session's state are compared in the server.
func TestContractsCorpus(t *testing.T) {
	var corpus struct {
		Min          int `json:"min_protocol_version"`
		Max          int `json:"max_protocol_version"`
		Preferred    int `json:"preferred_protocol_version"`
		Current      int `json:"current_protocol_version"`
		Negotiations []struct {
			ClientMin int `json:"client_min"`
			ClientMax int `json:"client_max"`
			Selected  *int
		}
		FrameTypes []string `json:"frame_types"`
	}
	sharedcorpus.Read(t, "contracts", &corpus)
	sharedcorpus.Same(t, "versions", []int{MinProtocolVersion, MaxProtocolVersion, PreferredProtocolVersion, CurrentProtocolVersion},
		[]int{corpus.Min, corpus.Max, corpus.Preferred, corpus.Current})
	for _, row := range corpus.Negotiations {
		sharedcorpus.Same(t, "negotiations", negotiated(row.ClientMin, row.ClientMax), row.Selected)
	}
	for _, name := range corpus.FrameTypes {
		if _, err := frames.DecodeFrame([]byte(`{"type":"` + name + `"}`)); err != nil {
			t.Error(err)
		}
	}
}

// TestWorkerHelloCorpus replays workerhello_golden: the versions that a worker's first
// message names, however it is written.
func TestWorkerHelloCorpus(t *testing.T) {
	var corpus struct {
		Hellos []struct {
			Name      string
			Hello     map[string]any
			ClientMin int `json:"client_min"`
			ClientMax int `json:"client_max"`
			Selected  *int
		}
	}
	sharedcorpus.Read(t, "workerhello", &corpus)
	for _, row := range corpus.Hellos {
		clientMin, clientMax := ParseClientRange(row.Hello)
		sharedcorpus.Same(t, row.Name, []any{clientMin, clientMax, negotiated(clientMin, clientMax)}, []any{row.ClientMin, row.ClientMax, row.Selected})
	}
}

// TestWorkerLinkCorpus replays worker_link_golden: where a worker connects to, what it
// sends, and how it reads a size.
func TestWorkerLinkCorpus(t *testing.T) {
	var corpus struct {
		Backoff   []float64 `json:"reconnect_backoff"`
		Permanent []int     `json:"permanent_statuses"`
		URLs      []struct {
			Name       string
			ManagerURL string `json:"manager_url"`
			Path, URL  string
		}
		Frames []struct {
			Name    string
			Message map[string]any
			Encoded string
		}
		SafeInts []struct {
			Name            string
			Value           json.RawMessage
			Default, Result float64
			MinVal          *int `json:"min_val"`
		} `json:"safe_ints"`
		Resize struct{ Cols, Rows, Min int } `json:"resize_defaults"`
	}
	sharedcorpus.Read(t, "worker_link", &corpus)
	waits := []float64{}
	for _, wait := range defaultReconnectBackoff {
		waits = append(waits, wait.Seconds())
	}
	sharedcorpus.Same(t, "reconnect_backoff", waits, corpus.Backoff)
	permanent := []int{}
	for status := http.StatusBadRequest; status < 600; status++ {
		if newBridge(&mockWorker{}).handlePermanentError(status, false) {
			permanent = append(permanent, status)
		}
	}
	sharedcorpus.Same(t, "permanent_statuses", permanent, corpus.Permanent)
	for _, row := range corpus.URLs {
		sharedcorpus.Same(t, "urls: "+row.Name, toWSURL(row.ManagerURL, row.Path), row.URL)
	}
	for _, row := range corpus.Frames {
		frame := queuedFrame{control: row.Message}
		if frame.isTerm = row.Message["type"] == "term"; frame.isTerm {
			frame.data, _ = row.Message["data"].(string)
		}
		got, err := encodeQueuedFrame(frame)
		if err != nil {
			t.Fatal(err)
		}
		sharedcorpus.Same(t, "frames: "+row.Name, decodedAll(t, got), decodedAll(t, row.Encoded))
	}
	for _, row := range corpus.SafeInts {
		if row.Default != math.Trunc(row.Default) {
			continue // a default is a whole number here
		}
		floor := math.MinInt
		if row.MinVal != nil {
			floor = *row.MinVal
		}
		var decoded, numbers any
		reader := json.NewDecoder(strings.NewReader(string(row.Value)))
		reader.UseNumber()
		if err := errors.Join(json.Unmarshal(row.Value, &decoded), reader.Decode(&numbers)); err != nil {
			t.Fatal(err)
		}
		want := math.MaxInt // what is too large stays the largest there is
		if row.Result < math.MaxInt {
			want = int(row.Result)
		}
		for _, value := range []any{decoded, numbers} {
			sharedcorpus.Same(t, "safe_ints: "+row.Name, safeInt(value, int(row.Default), floor), want)
		}
	}
	session := &mockSession{}
	b := newBridge(&mockWorker{session: session})
	for _, resize := range []map[string]any{{"type": "resize"}, {"type": "resize", "cols": corpus.Resize.Min - 1, "rows": corpus.Resize.Min - 1}} {
		session.sizes = nil
		b.dispatchControl(t.Context(), resize)
		sharedcorpus.Same(t, "resize_defaults", session.sizes, [][2]int{{corpus.Resize.Cols, corpus.Resize.Rows}})
	}
	b.dispatchControl(t.Context(), map[string]any{"type": "resize", "cols": corpus.Resize.Min, "rows": corpus.Resize.Min})
	sharedcorpus.Same(t, "resize_defaults", session.sizes[1], [2]int{corpus.Resize.Min, corpus.Resize.Min})
}

// decodedAll is what the other side reads in text: the keys of a control frame are sorted
// here, and as the sender wrote them there.
func decodedAll(t *testing.T, text string) []any {
	t.Helper()
	events, err := controlchannel.NewDecoder(controlchannel.DecoderOptions{}).Feed(text)
	if err != nil {
		t.Fatal(err)
	}
	all := []any{}
	for _, event := range events {
		if control, is := event.(controlchannel.ControlChunk); is {
			all = append(all, control.Control)
		} else {
			all = append(all, event)
		}
	}
	return all
}

// TestHijackableCorpus replays hijackable_golden: how far a program goes that somebody
// has taken over and lets go on step by step.
func TestHijackableCorpus(t *testing.T) {
	var corpus struct {
		Checkpoints int `json:"default_checkpoints"`
		Steps       []struct {
			Name     string
			Hijacked bool
			Requests []int
			Tokens   int
		}
		Gate map[string]any
	}
	sharedcorpus.Read(t, "hijackable", &corpus)
	for _, row := range corpus.Steps {
		worker := NewHijackable(nil)
		worker.SetHijacked(row.Hijacked)
		if len(row.Requests) == 0 {
			row.Requests = []int{corpus.Checkpoints}
		}
		for _, checkpoints := range row.Requests {
			worker.RequestStep(checkpoints)
		}
		sharedcorpus.Same(t, row.Name, worker.StepTokens(), row.Tokens)
	}

	synctest.Test(t, func(t *testing.T) {
		pass := func(worker *Hijackable) bool {
			ctx, stop := context.WithTimeout(t.Context(), time.Minute)
			defer stop()
			return worker.AwaitIfHijacked(ctx) == nil
		}
		if !pass(NewHijackable(nil)) {
			t.Error("a program that nobody has taken over does not go on")
		}
		stepping, taken := NewHijackable(nil), NewHijackable(nil)
		stepping.SetHijacked(true)
		stepping.RequestStep(2)
		got := map[string]any{}
		for _, name := range []string{"after_one_step", "after_two_steps"} {
			if !pass(stepping) {
				t.Error(name)
			}
			got[name] = stepping.StepTokens()
		}
		got["blocks_without_tokens"] = !pass(stepping)
		taken.SetHijacked(true)
		taken.RequestStep(4)
		taken.SetHijacked(false)
		got["tokens_after_resume"] = taken.StepTokens()
		taken.SetHijacked(true)
		got["tokens_after_rehijack"] = taken.StepTokens()
		sharedcorpus.Same(t, "gate", got, corpus.Gate)
	})
}
