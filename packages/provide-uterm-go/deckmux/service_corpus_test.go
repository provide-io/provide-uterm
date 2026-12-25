//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package deckmux

import (
	"encoding/json"
	"os"
	"regexp"
	"testing"

	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/ctrlmsg"
)

// canonical is a payload in the one text Python gives its value, so 1e2 and
// 100.0 compare equal while 3 and 3.0 do not.
func canonical(t *testing.T, payload string) string {
	t.Helper()
	var value any
	decodeUseNumber(t, payload, &value)
	text, err := ctrlmsg.CanonicalJSON(value)
	if err != nil {
		t.Fatal(err)
	}
	return text
}

// TestServiceCorpusUpdates replays every presence update of
// deckmux_service_golden.json, recorded from the reference by
// packages/provide-uterm-ts/testdata/gen_deckmux_service_golden.py.
func TestServiceCorpusUpdates(t *testing.T) {
	raw, err := os.ReadFile("../../provide-uterm-ts/testdata/deckmux_service_golden.json")
	if err != nil {
		t.Fatal(err)
	}
	var corpus struct {
		Numbers []struct {
			Raw          string   `json:"raw"`
			Sent         []string `json:"sent"`
			WarningReset bool     `json:"warning_reset"`
		} `json:"update_numbers"`
		Wire []struct {
			Raw       string `json:"raw"`
			Broadcast []struct {
				Msg json.RawMessage `json:"msg"`
			} `json:"broadcast"`
			WarningReset bool `json:"warning_reset"`
		} `json:"update_wire"`
	}
	if err := json.Unmarshal(raw, &corpus); err != nil {
		t.Fatal(err)
	}
	if len(corpus.Numbers) == 0 || len(corpus.Wire) == 0 {
		t.Fatal("empty corpus")
	}
	for _, row := range corpus.Numbers {
		var sent []string
		for _, frame := range row.Sent {
			sent = append(sent, frame[len("\x10\x0200000000:"):])
		}
		replayUpdate(t, row.Raw, sent, row.WarningReset)
	}
	for _, row := range corpus.Wire {
		var sent []string
		for _, record := range row.Broadcast {
			// Python lists an object's keys as they were written. A Go map has
			// no such order, so this port lists them sorted.
			keys := regexp.MustCompile(`\[\s*"b",\s*"a"\s*\]`)
			sent = append(sent, keys.ReplaceAllString(string(record.Msg), `["a","b"]`))
		}
		replayUpdate(t, row.Raw, sent, row.WarningReset)
	}
}

func replayUpdate(t *testing.T, raw string, sent []string, warningReset bool) {
	t.Helper()
	d, h := newService()
	ws, who := &fakeWS{}, fakePrincipal{"u1", "Alice"}
	_, _ = d.OnBrowserConnect("w1", ws, "operator", who)
	d.GetPresenceStore("w1").SetOwner("u1")
	tm := d.GetTransferManager("w1", nil)
	tm.CheckAutoTransfer(25, []string{"u2"})
	h.reset()
	before := mustJSON(t, d.GetPresenceStore("w1").GetAll()[0].ToDict())
	var msg map[string]any
	decodeUseNumber(t, raw, &msg)
	if err := d.HandleMessage("w1", ws, msg, who); err != nil {
		t.Fatalf("%s: %v", raw, err)
	}
	label := raw[:min(len(raw), 100)]
	if h.count() != len(sent) {
		t.Errorf("%s: %d broadcasts, Python sends %d", label, h.count(), len(sent))
		return
	}
	if len(sent) == 0 {
		if after := mustJSON(t, d.GetPresenceStore("w1").GetAll()[0].ToDict()); after != before {
			t.Errorf("%s: a refused update changed the store to %s", label, after)
		}
	} else if got, want := canonical(t, mustJSON(t, h.last().msg)), canonical(t, sent[0]); got != want {
		t.Errorf("%s:\n  go:     %s\n  python: %s", label, got, want)
	}
	if got, _ := tm.CheckAutoTransfer(25, []string{"u2"}); got != warningReset {
		t.Errorf("%s: warning reset = %v, Python %v", label, got, warningReset)
	}
}

// TestServiceCorpusQueue replays § queue: what is typed by who may not type yet.
// What is no text is no keystroke: it changes nothing, and nothing is said of it.
func TestServiceCorpusQueue(t *testing.T) {
	raw, err := os.ReadFile("../../provide-uterm-ts/testdata/deckmux_service_golden.json")
	if err != nil {
		t.Fatal(err)
	}
	type records []struct {
		Msg json.RawMessage `json:"msg"`
	}
	var corpus struct {
		Queue struct {
			Queue  records `json:"broadcast_on_queue"`
			Arrow  records `json:"broadcast_on_arrow"`
			None   records `json:"broadcast_on_no_keys"`
			After  records `json:"broadcast_after_no_text"`
			NoText []struct {
				Keys      json.RawMessage `json:"keys"`
				Broadcast records         `json:"broadcast"`
			} `json:"broadcast_on_no_text"`
		} `json:"queue"`
	}
	if err := json.Unmarshal(raw, &corpus); err != nil {
		t.Fatal(err)
	}
	queue := corpus.Queue
	if len(queue.Queue) != 1 || len(queue.NoText) == 0 {
		t.Fatal("empty corpus")
	}
	d, h := newService()
	ws, who := &fakeWS{}, fakePrincipal{subjectID: "00000000000000000000000000000001", displayName: "Coral Cobra"}
	_, _ = d.OnBrowserConnect("w1", ws, "viewer", who)
	replay := func(sent string, want records) {
		t.Helper()
		h.reset()
		var msg map[string]any
		decodeUseNumber(t, sent, &msg)
		if err := d.HandleMessage("w1", ws, msg, who); err != nil {
			t.Fatalf("%s: %v", sent, err)
		}
		if h.count() != len(want) {
			t.Fatalf("%s: %d broadcasts, Python sends %d", sent, h.count(), len(want))
		}
		if len(want) == 1 {
			if got, wanted := canonical(t, mustJSON(t, h.last().msg)), canonical(t, string(want[0].Msg)); got != wanted {
				t.Errorf("%s:\n  go:     %s\n  python: %s", sent, got, wanted)
			}
		}
	}
	replay(`{"type":"queued_input","keys":"ls"}`, queue.Queue)
	replay(`{"type":"queued_input","keys":"\u001b[A"}`, queue.Arrow)
	replay(`{"type":"queued_input"}`, queue.None)
	for _, row := range queue.NoText {
		replay(`{"type":"queued_input","keys":`+string(row.Keys)+`}`, row.Broadcast)
	}
	replay(`{"type":"queued_input","keys":"!"}`, queue.After)
}
