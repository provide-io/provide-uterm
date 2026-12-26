//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package audit

import (
	"bytes"
	"encoding/json"
	"log/slog"
	"math"
	"os"
	"path/filepath"
	"reflect"
	"strings"
	"sync"
	"testing"
)

type fixedClock struct{}

func (fixedClock) Wall() float64      { return 1_800_000_000.25 }
func (fixedClock) Monotonic() float64 { return 1.5 }

type setClock struct{ wall, monotonic float64 }

func (c setClock) Wall() float64      { return c.wall }
func (c setClock) Monotonic() float64 { return c.monotonic }

func chainAt(t *testing.T) (*Chain, string) {
	t.Helper()
	path := filepath.Join(t.TempDir(), "audit.log")
	return NewChain(path, Head{}, fixedClock{}), path
}

func read(t *testing.T, path string) string {
	t.Helper()
	raw, err := os.ReadFile(path)
	if err != nil {
		t.Fatal(err)
	}
	return string(raw)
}

// The first record of a chain is the one the reference writes for the same
// event at the same time: its hash was computed there.
func TestAChainWritesTheReferencesRecords(t *testing.T) {
	chain, path := chainAt(t)
	if chain.Head() != (Head{Hash: GenesisHash}) {
		t.Errorf("a new chain starts at %+v", chain.Head())
	}
	tenant := "acme"
	if err := chain.Append(Event{
		Action: "session.create", Principal: "böb", TenantID: &tenant, SessionID: "s1", SourceIP: "10.0.0.1",
		Detail: map[string]any{"n": 3, "f": 2.5, "list": []string{"<x>"}},
	}); err != nil {
		t.Fatal(err)
	}
	const hash = "fa62ac7ad6ceb4d5364129d9ee0c9ea1ed97932067a8a3d1c681c9512aca2db4" // pragma: allowlist secret
	want := `{"seq":1,"ts":1800000000.25,"mono_ns":1500000000,"action":"session.create","principal":"böb","tenant_id":"acme",` +
		`"session_id":"s1","session_tenant_id":null,"source_ip":"10.0.0.1","detail":{"f":2.5,"list":["<x>"],"n":3},"prev_hash":"` + GenesisHash +
		`","record_hash":"` + hash + `"}` + "\n"
	if got := read(t, path); got != want {
		t.Errorf("wrote\n%swant\n%s", got, want)
	}
	if chain.Head() != (Head{1, hash}) {
		t.Errorf("the head is %+v", chain.Head())
	}
}

// TestWrittenCorpus replays auditchain_golden.json § written: what is written
// verifies, whatever was done and by whom.
func TestWrittenCorpus(t *testing.T) {
	raw, err := os.ReadFile("../../provide-uterm-ts/testdata/auditchain_golden.json")
	if err != nil {
		t.Fatal(err)
	}
	var corpus struct {
		Written []struct {
			Name, Action, Line string
			Principal          string  `json:"principal_json"`
			TenantID           *string `json:"tenant_id"`
			SessionTenantID    *string `json:"session_tenant_id"`
			Detail             string  `json:"detail_json"`
			Wall               float64 `json:"ts"`
			Nanoseconds        float64 `json:"mono_ns"`
		}
	}
	if err := json.Unmarshal(raw, &corpus); err != nil || len(corpus.Written) == 0 {
		t.Fatalf("%d rows, %v", len(corpus.Written), err)
	}
	for _, row := range corpus.Written {
		path := filepath.Join(t.TempDir(), "audit.log")
		event := Event{Action: row.Action, TenantID: row.TenantID, SessionTenantID: row.SessionTenantID}
		if json.Unmarshal([]byte(row.Principal), &event.Principal) != nil || json.Unmarshal([]byte(row.Detail), &event.Detail) != nil {
			t.Fatal(row.Name)
		}
		if err := NewChain(path, Head{}, setClock{row.Wall, row.Nanoseconds / 1e9}).Append(event); err != nil {
			t.Fatal(err)
		}
		written := read(t, path)
		got, err := parseRecordLine(strings.TrimSpace(written))
		want, _ := parseRecordLine(strings.TrimSpace(row.Line))
		if err != nil || !reflect.DeepEqual(got, want) || !Verify(path, nil).OK {
			t.Errorf("%s: %v\n got %s\nwant %s", row.Name, err, written, row.Line)
		}
	}
}

// What a request can say and no reader of the log would read back the same is
// written as its text, and a zero without a sign.
func TestADetailWithoutAReadableForm(t *testing.T) {
	for _, row := range []struct {
		value any
		want  string
	}{
		{json.Number("1e999"), `{"unrepresentable":"{\"x\":Infinity}"}`},
		{func() {}, `{"unrepresentable":"it has no JSON form"}`},
		{math.Copysign(0, -1), `{"x":0}`},
	} {
		chain, path := chainAt(t)
		if err := chain.Append(Event{Detail: map[string]any{"x": row.value}}); err != nil {
			t.Fatal(err)
		}
		if text := read(t, path); !strings.Contains(text, `"detail":`+row.want+`,`) || !Verify(path, nil).OK {
			t.Errorf("%v is written as %s", row.value, text)
		}
	}
}

// Whatever a client had recorded, and however many at once, the log verifies,
// and a chain continued from its head goes on with it.
func TestAChainVerifies(t *testing.T) {
	chain, path := chainAt(t)
	if err := os.WriteFile(path, nil, 0o644); err != nil {
		t.Fatal(err)
	}
	deep := map[string]any{}
	for range 100 {
		deep = map[string]any{"in": deep}
	}
	fits := map[string]any{"in": map[string]any{}} // 2 deep, and 60 around it make 62, 63 with the record
	for range 61 {
		fits = map[string]any{"in": fits}
	}
	details := []map[string]any{
		nil, {}, deep, fits, {"in": fits}, {"no JSON": func() {}}, {"half a character": "\xff", "\u2028": "\x00\"\\"},
		{"big": 1e300, "small": 1e-7, "whole": 2.0, "int": 12345678901234567, "none": nil, "yes": true},
	}
	var wg sync.WaitGroup
	for _, detail := range details {
		wg.Go(func() {
			if err := chain.Append(Event{Action: "a", Detail: detail}); err != nil {
				t.Error(err)
			}
		})
	}
	wg.Wait()
	head := chain.Head()
	if err := NewChain(path, head, fixedClock{}).Append(Event{Action: "later"}); err != nil {
		t.Fatal(err)
	}
	if result := Verify(path, nil); !result.OK || result.Count != len(details)+1 || head.Seq != int64(len(details)) {
		t.Errorf("%+v after %+v", result, head)
	}
	if text := read(t, path); strings.Count(text, `"detail":{"unrepresentable":`) != 3 || strings.Count(text, `"detail":{}`) != 3 {
		t.Errorf("the log is\n%s", text)
	}
	if info, err := os.Stat(path); err != nil || info.Mode().Perm() != 0o600 {
		t.Errorf("the log can be read by others: %v, %v", info.Mode(), err)
	}
}

// A record that cannot be written does not count: the chain goes on where the
// log ends.
func TestAFailedAppendLeavesTheHead(t *testing.T) {
	path := filepath.Join(t.TempDir(), "later", "audit.log")
	chain := NewChain(path, Head{}, fixedClock{})
	if err := chain.Append(Event{Action: "lost"}); err == nil {
		t.Error("a record was written to nowhere")
	}
	if err := os.Mkdir(filepath.Dir(path), 0o700); err != nil {
		t.Fatal(err)
	}
	if err := chain.Append(Event{Action: "kept"}); err != nil {
		t.Fatal(err)
	}
	if result := Verify(path, &Head{1, chain.Head().Hash}); !result.OK {
		t.Errorf("%+v", result)
	}
}

// A record is as long as it is, and the log is read again whatever that is.
func TestALineHasNoLimit(t *testing.T) {
	chain, path := chainAt(t)
	for range 2 {
		if err := chain.Append(Event{Action: "a", Detail: map[string]any{"text": strings.Repeat("x", 2<<20)}}); err != nil {
			t.Fatal(err)
		}
	}
	head := chain.Head()
	if result := Verify(path, &head); !result.OK || result.Count != 2 {
		t.Errorf("%+v", result)
	}
}

func TestTheLogHasNoWholeFingerprintAndTheChainHas(t *testing.T) {
	var log bytes.Buffer
	trail := NewTrail(slog.New(slog.NewJSONHandler(&log, nil)))
	path := filepath.Join(t.TempDir(), "audit.log")
	if err := trail.Open(t.Context(), path, &heads{}, fixedClock{}); err != nil {
		t.Fatal(err)
	}
	short := "SHA256:" + strings.Repeat("a", 32)
	whole := short + strings.Repeat("b", 11)
	trail.Record(Event{Action: "a", Detail: map[string]any{"fingerprint": whole, "two": whole + " " + whole, "n": 1, "longer": whole + "b"}})
	if text := log.String(); strings.Count(text, short+"...") != 3 || strings.Count(text, whole) != 1 {
		t.Error(text)
	}
	if text := read(t, path); !strings.Contains(text, `"fingerprint":"`+whole+`"`) {
		t.Error(text)
	}
}
