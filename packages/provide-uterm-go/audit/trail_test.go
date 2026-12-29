//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package audit

import (
	"bytes"
	"context"
	"encoding/json"
	"errors"
	"log/slog"
	"os"
	"path/filepath"
	"strings"
	"sync"
	"testing"
	"time"

	cp "github.com/provide-io/provide-uterm/packages/provide-uterm-go/controlplane"
)

// heads is a store of one head, which fails with err.
type heads struct {
	mu   sync.Mutex
	head *cp.AuditHead
	sets int
	err  error
}

func (h *heads) GetAuditHead(context.Context) (*cp.AuditHead, error) { return h.head, h.err }

func (h *heads) SetAuditHead(_ context.Context, seq int64, hash string) error {
	h.mu.Lock()
	defer h.mu.Unlock()
	h.sets++
	if h.err == nil && (h.head == nil || seq > h.head.Seq) {
		h.head = &cp.AuditHead{Seq: seq, RecordHash: hash}
	}
	return h.err
}

func (h *heads) stored() (int, Head) {
	h.mu.Lock()
	defer h.mu.Unlock()
	return h.sets, Head{h.head.Seq, h.head.RecordHash}
}

func trailTo(log *bytes.Buffer) *Trail { return NewTrail(slog.New(slog.NewTextHandler(log, nil))) }

const alarm = "audit_chain_integrity_alarm"

// Every run goes on where the last one ended, and a log that is not what the
// last one left is an alarm.
func TestATrailContinuesItsChain(t *testing.T) {
	path := filepath.Join(t.TempDir(), "audit.log")
	store := &heads{}
	run := func(name, reason string, actions ...string) {
		t.Helper()
		var log bytes.Buffer
		trail := trailTo(&log)
		if err := trail.Open(context.Background(), path, store, fixedClock{}); err != nil {
			t.Fatalf("%s: %v", name, err)
		}
		stop := trail.KeepHead(store, time.Hour)
		for _, action := range actions {
			trail.Record(Event{Action: action, Principal: "ada", SessionID: "s1", SourceIP: "10.0.0.1"})
		}
		stop()
		text := log.String()
		if strings.Contains(text, alarm) != (reason != "") || !strings.Contains(text, reason) {
			t.Errorf("%s logged\n%s", name, text)
		}
		if reason != "" && !strings.Contains(text, "action=audit.chain_integrity_alarm") {
			t.Errorf("%s is not in the audit log\n%s", name, text)
		}
		for _, action := range actions {
			if !strings.Contains(text, "action="+action+" principal=ada tenant_id=<nil> session_id=s1 session_tenant_id=<nil> source_ip=10.0.0.1 detail=map[]") {
				t.Errorf("%s: %s is not in the log\n%s", name, action, text)
			}
		}
	}
	run("a run in which nothing happens", "")
	run("the one after it", "", "one", "two")
	run("the next", "", "three")
	if result := Verify(path, &Head{store.head.Seq, store.head.RecordHash}); !result.OK || result.Count != 3 {
		t.Errorf("%+v", result)
	}

	whole := read(t, path)
	lines := strings.SplitAfter(whole, "\n")
	cut := strings.Join(lines[:2], "")
	if err := os.WriteFile(path, []byte(cut), 0o600); err != nil {
		t.Fatal(err)
	}
	run("a log cut short", "head mismatch", "again")
	if result := Verify(path, nil); !result.OK || result.Count != 3 {
		t.Errorf("a cut log is not continued from its end: %+v", result)
	}

	if err := os.Remove(path); err != nil {
		t.Fatal(err)
	}
	run("a log taken away", "audit log not found")

	store.head = nil
	if err := os.WriteFile(path, []byte(strings.Replace(whole, "two", "six", 1)), 0o600); err != nil {
		t.Fatal(err)
	}
	run("a changed log without a head", "record hash mismatch")
	if !strings.Contains(read(t, path), "six") {
		t.Error("the changed log is gone")
	}
}

// TestAuditStartupCorpus: a log is judged by whether it goes through the head
// that was kept, whole and unaltered (auditchain § startup). One that goes on
// from there is what a crash leaves, and a warning says how far.
func TestAuditStartupCorpus(t *testing.T) {
	raw, err := os.ReadFile("../../provide-uterm-ts/testdata/auditchain_golden.json")
	if err != nil {
		t.Fatal(err)
	}
	var corpus struct {
		Startup []struct {
			Name       string            `json:"name"`
			Lines      *string           `json:"lines"`
			Head       []json.RawMessage `json:"head"`
			Alarm      *string           `json:"alarm"`
			Ahead      int64             `json:"ahead"`
			ResumedSeq int64             `json:"resumed_seq"`
		} `json:"startup"`
	}
	if err := json.Unmarshal(raw, &corpus); err != nil || len(corpus.Startup) != 15 {
		t.Fatalf("%d startup rows, %v", len(corpus.Startup), err)
	}
	for _, row := range corpus.Startup {
		path := filepath.Join(t.TempDir(), "audit.log")
		if row.Lines != nil {
			if err := os.WriteFile(path, []byte(*row.Lines), 0o600); err != nil {
				t.Fatal(err)
			}
		}
		store := &heads{}
		if row.Head != nil {
			store.head = &cp.AuditHead{}
			if json.Unmarshal(row.Head[0], &store.head.Seq) != nil || json.Unmarshal(row.Head[1], &store.head.RecordHash) != nil {
				t.Fatalf("%s: head %s", row.Name, row.Head)
			}
		}
		var log bytes.Buffer
		trail := NewTrail(slog.New(slog.NewJSONHandler(&log, nil)))
		if err := trail.Open(context.Background(), path, store, fixedClock{}); err != nil {
			t.Fatalf("%s: %v", row.Name, err)
		}
		var alarmed *string
		var ahead int64
		for entry := range strings.Lines(log.String()) {
			var logged struct {
				Msg           string `json:"msg"`
				Reason        string `json:"reason"`
				CheckpointSeq int64  `json:"checkpoint_seq"`
				HeadSeq       int64  `json:"head_seq"`
			}
			if err := json.Unmarshal([]byte(entry), &logged); err != nil {
				t.Fatal(err)
			}
			switch logged.Msg {
			case alarm:
				alarmed = &logged.Reason
			case "audit_chain_ahead_of_checkpoint":
				ahead += logged.HeadSeq - logged.CheckpointSeq
			}
		}
		if (alarmed == nil) != (row.Alarm == nil) || alarmed != nil && *alarmed != *row.Alarm {
			t.Errorf("%s: the wrong alarm\n%s", row.Name, log.String())
		}
		if got := trail.chain.Head().Seq; ahead != row.Ahead || got != row.ResumedSeq {
			t.Errorf("%s: %d ahead, continued from %d; want %d and %d", row.Name, ahead, got, row.Ahead, row.ResumedSeq)
		}
	}
}

// A store that cannot be asked, or a log that cannot be read, is no new chain.
func TestATrailThatCannotBeOpened(t *testing.T) {
	broken := errors.New("broken")
	file := filepath.Join(t.TempDir(), "file")
	if err := os.WriteFile(file, nil, 0o600); err != nil {
		t.Fatal(err)
	}
	trail := trailTo(&bytes.Buffer{})
	if err := trail.Open(context.Background(), file, &heads{err: broken}, fixedClock{}); !errors.Is(err, broken) {
		t.Errorf("a broken store: %v", err)
	}
	if err := trail.Open(context.Background(), filepath.Join(file, "log"), &heads{}, fixedClock{}); err == nil {
		t.Error("a log below a file was opened")
	}
}

// Nothing that goes wrong with the chain stops what is recorded, or the server.
func TestATrailOutlivesItsChain(t *testing.T) {
	var log bytes.Buffer
	trail := trailTo(&log)
	store := &heads{}
	if err := trail.Open(context.Background(), filepath.Join(t.TempDir(), "none", "log"), store, fixedClock{}); err != nil {
		t.Fatal(err)
	}
	trail.Record(Event{Action: "session.create"})
	store.err = errors.New("the disk is gone")
	trail.KeepHead(store, time.Hour)()
	if strings.Contains(log.String(), "the disk is gone") {
		t.Error("logged a checkpoint error verbatim")
	}
	for _, want := range []string{"action=session.create principal", "audit_chain_append_failed failed=true", "audit_head_checkpoint_error failed=true"} {
		if !strings.Contains(log.String(), want) {
			t.Errorf("no %q in\n%s", want, log.String())
		}
	}
}

// The head is stored while the server runs, for a server that is killed.
func TestTheHeadIsKeptWhileTheServerRuns(t *testing.T) {
	trail := trailTo(&bytes.Buffer{})
	store := &heads{}
	if err := trail.Open(context.Background(), filepath.Join(t.TempDir(), "log"), store, fixedClock{}); err != nil {
		t.Fatal(err)
	}
	trail.Record(Event{Action: "session.create"})
	stop := trail.KeepHead(store, time.Millisecond)
	defer stop()
	for deadline := time.Now().Add(10 * time.Second); ; time.Sleep(time.Millisecond) {
		if sets, head := store.stored(); sets > 2 && head == trail.chain.Head() {
			return
		}
		if time.Now().After(deadline) {
			t.Fatal("the head was not stored")
		}
	}
}
