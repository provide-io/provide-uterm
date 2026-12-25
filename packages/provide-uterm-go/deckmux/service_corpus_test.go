//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package deckmux

import (
	"encoding/json"
	"os"
	"regexp"
	"strings"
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

// A huge integer is exact in Python, so it is a number JSON can carry.
func TestFiniteNumbersAllowsHugeIntegers(t *testing.T) {
	huge := json.Number("1" + strings.Repeat("0", 400))
	if !finiteNumbers(map[string]any{"a": []any{huge, true}}) {
		t.Error("a huge integer was refused")
	}
}
