//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package deckmux

import (
	"encoding/json"
	"fmt"
	"os"
	"regexp"
	"slices"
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
	ws, who := &fakeWS{}, fakePrincipal{subjectID: "u1", displayName: "Alice", tenant: &acme}
	sync, err := d.OnBrowserConnect("w1", ws, "operator", who)
	if err != nil {
		t.Fatal(err)
	}
	id, ok := sync["your_id"].(string)
	if !ok || id != "acme/u1" {
		t.Fatalf("unexpected operator identity %v", sync["your_id"])
	}
	store := d.GetPresenceStore("w1")
	store.SetOwner(id)
	if owner, ok := store.GetOwner(); !ok || owner.UserID != id {
		t.Fatal("the connected operator must own the session")
	}
	tm := d.GetTransferManager("w1", nil)
	if warned, _ := tm.CheckAutoTransfer(25, []string{"u2"}); !warned {
		t.Fatal("missing initial idle warning")
	}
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
	ws := &fakeWS{}
	ws.id = fmt.Sprintf("%032x", 1)
	_, _ = d.OnBrowserConnect("w1", ws, "viewer", nil)
	replay := func(sent string, want records) {
		t.Helper()
		h.reset()
		var msg map[string]any
		decodeUseNumber(t, sent, &msg)
		if err := d.HandleMessage("w1", ws, msg, nil); err != nil {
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

// acme and globex are tenants of the corpus.
var acme, globex = "acme", "globex"

// said is a list of broadcasts, as the corpus and as the fake hub hold it.
type said []struct {
	WorkerID string          `json:"worker_id"`
	Msg      json.RawMessage `json:"msg"`
}

// compare tells of a difference between got and the text of the corpus.
func compare(t *testing.T, label string, got any, want json.RawMessage) {
	t.Helper()
	if got, want := canonical(t, mustJSON(t, got)), canonical(t, string(want)); got != want {
		t.Errorf("%s:\n  go:     %s\n  python: %s", label, got, want)
	}
}

// socket is the nth connection that the corpus counts.
func socket(n int) *fakeWS {
	ws := &fakeWS{}
	ws.id = fmt.Sprintf("%032x", n)
	return ws
}

// told compares what was broadcast, at most one message, with the corpus.
func told(t *testing.T, label string, h *fakeHub, want said) {
	t.Helper()
	if h.count() != len(want) {
		t.Errorf("%s: %d broadcasts, Python sends %d", label, h.count(), len(want))
		return
	}
	if len(want) > 1 {
		t.Fatalf("%s: this test compares one broadcast", label)
	}
	if len(want) == 1 {
		compare(t, label, h.last().msg, want[0].Msg)
	}
	h.reset()
}

// TestServiceCorpusPeople replays § identity and namesakes: a name means somebody
// within a tenant, and only a browser itself is told who it is.
func TestServiceCorpusPeople(t *testing.T) {
	raw, err := os.ReadFile("../../provide-uterm-ts/testdata/deckmux_service_golden.json")
	if err != nil {
		t.Fatal(err)
	}
	var corpus struct {
		Identity  map[string]json.RawMessage
		Namesakes struct {
			Sync  json.RawMessage `json:"last_sync"`
			Steps map[string]said
			Left  said `json:"broadcast_on_leave"`
		}
	}
	if err := json.Unmarshal(raw, &corpus); err != nil || len(corpus.Identity) != 4 || len(corpus.Namesakes.Steps) != 6 {
		t.Fatalf("%+v %v", corpus, err)
	}
	for name, who := range map[string]any{
		"anonymous":          nil,
		"blank_display_name": fakePrincipal{subjectID: "sre:carol", tenant: &acme},
		"named":              fakePrincipal{subjectID: "sre:alice", displayName: "Alice", tenant: &acme},
		"unnamed_principal":  fakePrincipal{subjectID: "sre:bob", tenant: &acme},
	} {
		d, _ := newService()
		sync, _ := d.OnBrowserConnect("w1", socket(1), "viewer", who)
		compare(t, name, sync, corpus.Identity[name])
	}

	d, h := newService()
	people := []fakePrincipal{{subjectID: "alice", tenant: &acme}, {subjectID: "alice", tenant: &globex}, {subjectID: "alice"}, {subjectID: "acme/alice"}}
	var last map[string]any
	for n, one := range people {
		last, _ = d.OnBrowserConnect("w1", socket(n+1), "viewer", one)
	}
	compare(t, "the last to come", last, corpus.Namesakes.Sync)
	h.reset()
	tabs := []*fakeWS{socket(1), socket(2), socket(3)}
	for _, step := range []struct {
		name string
		who  int
		msg  map[string]any
	}{
		{"asks", 0, map[string]any{"type": "control_request"}},
		{"a_namesake_asks", 1, map[string]any{"type": "control_request"}},
		{"one_without_a_tenant_asks", 2, map[string]any{"type": "control_request"}},
		{"a_namesake_moves", 1, map[string]any{"type": "presence_update", "scroll_line": 7}},
		{"types", 2, map[string]any{"type": "queued_input", "keys": "ls"}},
		{"gives_it_back", 0, map[string]any{"type": "control_request"}},
	} {
		if err := d.HandleMessage("w1", tabs[step.who], step.msg, people[step.who]); err != nil {
			t.Fatal(err)
		}
		told(t, step.name, h, corpus.Namesakes.Steps[step.name])
	}
}

// TestServiceCorpusConnections replays § idle, tabs and last_one_out: somebody is
// present for as long as one of their connections is open, and what a session kept
// goes with the last of them.
func TestServiceCorpusConnections(t *testing.T) {
	raw, err := os.ReadFile("../../provide-uterm-ts/testdata/deckmux_service_golden.json")
	if err != nil {
		t.Fatal(err)
	}
	var corpus struct {
		Idle struct {
			Sync json.RawMessage `json:"joiner_sync"`
		}
		Tabs struct {
			Sync   json.RawMessage `json:"second_sync"`
			After  said            `json:"broadcast_after_second"`
			Closed map[string]struct {
				Broadcast said
				Users     []string
			}
		}
		Last struct {
			Left said `json:"broadcast_on_leave"`
			Kept []string
			Sync json.RawMessage `json:"sync_again"`
			Got  said            `json:"broadcast_on_grant"`
		} `json:"last_one_out"`
	}
	if err := json.Unmarshal(raw, &corpus); err != nil || len(corpus.Tabs.Closed) != 4 || corpus.Last.Kept == nil {
		t.Fatalf("%+v %v", corpus, err)
	}
	told := func(label string, h *fakeHub, want said) {
		t.Helper()
		told(t, label, h, want)
	}
	connect := func(d *DeckMuxPresence, ws Conn, role string, who any) map[string]any {
		t.Helper()
		sync, err := d.OnBrowserConnect("w1", ws, role, who)
		if err != nil {
			t.Fatal(err)
		}
		return sync
	}
	alice := fakePrincipal{subjectID: "sre:alice", displayName: "Alice", tenant: &acme}

	d, _ := newService()
	connect(d, socket(1), "viewer", nil)
	withTimeNow(t, timeNow()+3600)
	compare(t, "idle", connect(d, socket(2), "viewer", nil), corpus.Idle.Sync)

	d, h := newService()
	first, second := socket(2), socket(3)
	connect(d, socket(1), "viewer", nil)
	connect(d, first, "viewer", alice)
	for _, msg := range []map[string]any{{"type": "control_request"}, {"type": "presence_update", "scroll_line": 7}} {
		if err := d.HandleMessage("w1", first, msg, alice); err != nil {
			t.Fatal(err)
		}
	}
	h.reset()
	compare(t, "second tab", connect(d, second, "operator", alice), corpus.Tabs.Sync)
	told("second tab", h, corpus.Tabs.After)
	for _, one := range []struct {
		name string
		tab  Conn
	}{{"never_joined", socket(4)}, {"first", first}, {"first_again", first}, {"second", second}} {
		if err := d.OnBrowserDisconnect("w1", one.tab); err != nil {
			t.Fatal(err)
		}
		want := corpus.Tabs.Closed[one.name]
		told(one.name, h, want.Broadcast)
		users := []string{}
		for _, user := range d.GetPresenceStore("w1").GetAll() {
			users = append(users, user.UserID)
		}
		if !slices.Equal(users, want.Users) {
			t.Errorf("%s: %v, want %v", one.name, users, want.Users)
		}
	}

	d, h = newService()
	first, again := socket(1), socket(2)
	connect(d, first, "viewer", alice)
	if err := d.HandleMessage("w1", first, map[string]any{"type": "queued_input", "keys": "ls"}, alice); err != nil {
		t.Fatal(err)
	}
	h.reset()
	if err := d.OnBrowserDisconnect("w1", first); err != nil {
		t.Fatal(err)
	}
	told("the last one leaves", h, corpus.Last.Left)
	if kept := len(d.presenceStores) + len(d.transferManagers) + len(d.connections); kept != len(corpus.Last.Kept) {
		t.Errorf("%d things kept, want %v", kept, corpus.Last.Kept)
	}
	compare(t, "back again", connect(d, again, "viewer", alice), corpus.Last.Sync)
	if err := d.HandleMessage("w1", again, map[string]any{"type": "control_request"}, alice); err != nil {
		t.Fatal(err)
	}
	told("control again", h, corpus.Last.Got)
}
