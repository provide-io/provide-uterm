//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package audit

import (
	"bytes"
	"context"
	"encoding/hex"
	"encoding/json"
	"errors"
	"os"
	"path/filepath"
	"strings"
	"testing"

	cp "github.com/provide-io/provide-uterm/packages/provide-uterm-go/controlplane"
)

type tornRow struct {
	Name, Lines, Log string
	LinesHex         string `json:"lines_hex"`
	LogHex           string `json:"log_hex"`
	Head             []json.RawMessage
	Alarm, Cut       *string
	Ahead            int64
	ResumedSeq       int64 `json:"resumed_seq"`
}

func unhex(t *testing.T, digits string) string {
	t.Helper()
	text, err := hex.DecodeString(digits)
	if err != nil {
		t.Fatal(err)
	}
	return string(text)
}

// TestTornCorpus replays auditchain_golden.json § torn and torn_bytes: a record that a crash left
// half written is cut off and said to have been, and any other damage stays.
func TestTornCorpus(t *testing.T) {
	raw, err := os.ReadFile("../../provide-uterm-ts/testdata/auditchain_golden.json")
	if err != nil {
		t.Fatal(err)
	}
	var corpus struct {
		Torn []tornRow
		// Bytes are rows with bytes that are no text, or no whole one.
		Bytes []tornRow `json:"torn_bytes"`
	}
	if err := json.Unmarshal(raw, &corpus); err != nil || len(corpus.Torn) == 0 || len(corpus.Bytes) == 0 {
		t.Fatalf("%d and %d rows, %v", len(corpus.Torn), len(corpus.Bytes), err)
	}
	for _, row := range append(corpus.Torn, corpus.Bytes...) {
		row.Lines += unhex(t, row.LinesHex)
		row.Log += unhex(t, row.LogHex)
		path := filepath.Join(t.TempDir(), "audit.log")
		if err := os.WriteFile(path, []byte(row.Lines), 0o600); err != nil {
			t.Fatal(err)
		}
		store := &heads{}
		if row.Head != nil {
			store.head = &cp.AuditHead{}
			if json.Unmarshal(row.Head[0], &store.head.Seq) != nil || json.Unmarshal(row.Head[1], &store.head.RecordHash) != nil {
				t.Fatalf("%s: head %s", row.Name, row.Head)
			}
		}
		var log bytes.Buffer
		trail := trailTo(&log)
		if err := trail.Open(context.Background(), path, store, fixedClock{}); err != nil {
			t.Fatalf("%s: %v", row.Name, err)
		}
		logged := log.String()
		if strings.Contains(logged, "msg="+alarm) != (row.Alarm != nil) || row.Alarm != nil && !strings.Contains(logged, *row.Alarm) {
			t.Errorf("%s: the wrong alarm\n%s", row.Name, logged)
		}
		if strings.Contains(logged, "ahead_of_checkpoint") != (row.Ahead > 0) {
			t.Errorf("%s: not %d ahead\n%s", row.Name, row.Ahead, logged)
		}
		added, kept := strings.CutPrefix(read(t, path), row.Log)
		if !kept {
			t.Errorf("%s: the log is\n%s", row.Name, read(t, path))
		}
		resumed := trail.chain.Head().Seq
		if row.Cut != nil {
			record, err := parseRecordLine(strings.TrimSpace(added))
			detail, _ := record["detail"].(map[string]any)
			if err != nil || record["action"] != "audit.torn_record_cut" || len(detail) != 1 || detail["text"] != *row.Cut || !Verify(path, nil).OK {
				t.Errorf("%s: added %s, %v", row.Name, added, err)
			}
			resumed--
		} else if added != "" {
			t.Errorf("%s: added %s", row.Name, added)
		}
		if resumed != row.ResumedSeq {
			t.Errorf("%s: went on from %d, want %d", row.Name, resumed, row.ResumedSeq)
		}
	}
}

// No record nests as deep as this, so it is no part of one.
func TestADeepLineIsNotTorn(t *testing.T) {
	line := []byte(`{"seq":1,"ts":` + strings.Repeat("[", 200_000))
	if tornRecord(nil)(nil, line) || !tornRecord(nil)(nil, line[:200]) {
		t.Error("the deep line would be cut, or the other would not")
	}
}

// A character that was cut through is one that cannot be read, not two or three.
func TestATornCharacter(t *testing.T) {
	path := filepath.Join(t.TempDir(), "audit.log")
	if err := os.WriteFile(path, []byte("{\"seq\":1,\"ts\":1,\"action\":\"\xe2\x98"), 0o600); err != nil {
		t.Fatal(err)
	}
	if err := trailTo(&bytes.Buffer{}).Open(context.Background(), path, &heads{}, fixedClock{}); err != nil {
		t.Fatal(err)
	}
	if text := read(t, path); !strings.Contains(text, `\"action\":\"`+"\ufffd\"}") {
		t.Errorf("the log is %s", text)
	}
}

// A log that cannot be mended is judged as it is, and the server starts.
func TestALogThatCannotBeMended(t *testing.T) {
	path := filepath.Join(t.TempDir(), "audit.log")
	if err := os.WriteFile(path, []byte("{"), 0o400); err != nil {
		t.Fatal(err)
	}
	var log bytes.Buffer
	if err := trailTo(&log).Open(context.Background(), path, &heads{}, fixedClock{}); err != nil {
		t.Fatal(err)
	}
	if text := log.String(); !strings.Contains(text, "audit_chain_not_mended") || !strings.Contains(text, "unparseable line 1") {
		t.Errorf("logged %s", text)
	}
}

var errDisk = errors.New("the disk is full")

// faulty is a log on a disk that fails: it takes only part of a text, does not
// sync, or does not take back what it has.
type faulty struct {
	logFile
	write, sync, truncate bool
}

func (f *faulty) WriteString(text string) (int, error) {
	if !f.write {
		return f.logFile.WriteString(text)
	}
	n, _ := f.logFile.WriteString(text[:len(text)/2])
	return n, errDisk
}

func (f *faulty) Sync() error {
	if f.sync {
		return errDisk
	}
	return f.logFile.Sync()
}

func (f *faulty) Truncate(size int64) error {
	if f.truncate {
		return errDisk
	}
	return f.logFile.Truncate(size)
}

// A record that is not whole, or not known to be on the disk, is taken back, and
// where it cannot be, nothing is written behind it until it can.
func TestARecordThatFailsIsTakenBack(t *testing.T) {
	chain, path := chainAt(t)
	disk := &faulty{}
	chain.open = func(path string) (logFile, error) {
		var err error
		disk.logFile, err = openLog(path)
		return disk, err
	}
	step := func(fails faulty, action string, kept bool, lines int) {
		t.Helper()
		disk.write, disk.sync, disk.truncate = fails.write, fails.sync, fails.truncate
		before := chain.Head()
		if err := chain.Append(Event{Action: action}); (err == nil) != kept || err != nil && !errors.Is(err, errDisk) {
			t.Errorf("%s: %v", action, err)
		}
		if (chain.Head() != before) != kept {
			t.Errorf("%s: the head went from %+v to %+v", action, before, chain.Head())
		}
		if text := read(t, path); strings.Count(text, "\n") != lines {
			t.Errorf("%s: %d lines wanted\n%s", action, lines, text)
		}
	}
	step(faulty{}, "first", true, 1)
	step(faulty{write: true}, "torn", false, 1)
	step(faulty{}, "second", true, 2)
	step(faulty{sync: true}, "unsynced", false, 2)
	step(faulty{}, "third", true, 3)
	step(faulty{write: true, truncate: true}, "stuck", false, 3)
	stuck := read(t, path)
	step(faulty{truncate: true}, "behind it", false, 3)
	if text := read(t, path); text != stuck || strings.HasSuffix(text, "\n") {
		t.Errorf("something was written behind half a record\n%s", text)
	}
	step(faulty{}, "fourth", true, 4)
	if result := Verify(path, &Head{4, chain.Head().Hash}); !result.OK {
		t.Errorf("%+v", result)
	}
}
