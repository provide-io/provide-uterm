//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package cli

import (
	"bytes"
	"encoding/hex"
	"encoding/json"
	"os"
	"path/filepath"
	"strings"
	"testing"
)

func verifyLines(t *testing.T, lines []string, head *expectedHead) verifyResult {
	t.Helper()
	return verifyBytes(t, []byte(strings.Join(lines, "\n")+"\n"), head)
}

func verifyBytes(t *testing.T, log []byte, head *expectedHead) verifyResult {
	t.Helper()
	path := filepath.Join(t.TempDir(), "audit.log")
	if err := os.WriteFile(path, log, 0o600); err != nil {
		t.Fatal(err)
	}
	return verifyAuditLog(path, head)
}

type corpusVerdict struct {
	OK          bool    `json:"ok"`
	Count       int     `json:"count"`
	HeadSeq     *int64  `json:"head_seq"`
	HeadHash    *string `json:"head_hash"`
	FirstBadSeq *int64  `json:"first_bad_seq"`
	Reason      *string `json:"reason"`
}

func (v corpusVerdict) check(t *testing.T, name string, result verifyResult) {
	t.Helper()
	want := verifyResult{OK: v.OK, Count: v.Count, HeadSeq: v.HeadSeq, HeadHash: v.HeadHash, FirstBadSeq: v.FirstBadSeq}
	if v.Reason != nil {
		want.Reason = *v.Reason
	}
	got, _ := json.Marshal(result)
	if wanted, _ := json.Marshal(want); string(got) != string(wanted) {
		t.Errorf("%s:\n got %s\nwant %s", name, got, wanted)
	}
}

// Every verdict of the shared corpus.
func TestAuditChainCorpus(t *testing.T) {
	raw, err := os.ReadFile("../../provide-uterm-ts/testdata/auditchain_golden.json")
	if err != nil {
		t.Fatal(err)
	}
	var corpus struct {
		Verified []struct {
			Name         string            `json:"name"`
			Records      []json.RawMessage `json:"records"`
			ExpectedHead []json.RawMessage `json:"expected_head"`
			Result       corpusVerdict     `json:"result"`
		} `json:"verified"`
		Lines []struct {
			Name   string        `json:"name"`
			Text   string        `json:"text"`
			Result corpusVerdict `json:"result"`
		} `json:"lines"`
		MaxRecordDepth int `json:"max_record_depth"`
		Unreadable     []struct {
			Name     string        `json:"name"`
			BytesHex string        `json:"bytes_hex"`
			Result   corpusVerdict `json:"result"`
		} `json:"unreadable"`
	}
	if err := json.Unmarshal(raw, &corpus); err != nil {
		t.Fatal(err)
	}
	if len(corpus.Verified) != 21 || len(corpus.Lines) != 14 || len(corpus.Unreadable) != 11 {
		t.Fatalf("%d records rows, %d lines rows, %d unreadable rows",
			len(corpus.Verified), len(corpus.Lines), len(corpus.Unreadable))
	}
	if corpus.MaxRecordDepth != maxRecordDepth {
		t.Errorf("max_record_depth %d, want %d", maxRecordDepth, corpus.MaxRecordDepth)
	}
	for _, row := range corpus.Verified {
		var lines []string
		for _, record := range row.Records {
			var line bytes.Buffer
			if err := json.Compact(&line, record); err != nil {
				t.Fatal(err)
			}
			lines = append(lines, line.String())
		}
		var head *expectedHead
		if row.ExpectedHead != nil {
			head = &expectedHead{}
			if json.Unmarshal(row.ExpectedHead[0], &head.seq) != nil || json.Unmarshal(row.ExpectedHead[1], &head.hash) != nil {
				t.Fatalf("%s: head %s", row.Name, row.ExpectedHead)
			}
		}
		row.Result.check(t, row.Name, verifyLines(t, lines, head))
	}
	for _, row := range corpus.Lines {
		row.Result.check(t, row.Name, verifyLines(t, []string{row.Text}, nil))
	}
	for _, row := range corpus.Unreadable {
		log, err := hex.DecodeString(row.BytesHex)
		if err != nil {
			t.Fatal(err)
		}
		row.Result.check(t, row.Name, verifyBytes(t, log, nil))
	}
}

// The hash covers known fields, each once. Anything else in a line is content
// nobody signed, which a reader of the log would still see.
func TestAuditChainRefusesWhatTheHashDoesNotCover(t *testing.T) {
	good, _ := signRecord(t, baseFields(1, genesisHash))
	if res := verifyLines(t, []string{good}, nil); !res.OK {
		t.Fatalf("the untouched record: %+v", res)
	}
	for name, c := range map[string]struct{ line, reason string }{
		"an unknown field":     {strings.Replace(good, "{", `{"approved_by":"root",`, 1), "malformed record"},
		"a field in capitals":  {strings.Replace(good, "{", `{"Principal":"user:mallory",`, 1), "malformed record"},
		"a field twice":        {strings.Replace(good, "{", `{"principal":"user:mallory",`, 1), "duplicate field on line 1"},
		"a field twice inside": {strings.Replace(good, `{"k":`, `{"k":"forged","k":`, 1), "duplicate field on line 1"},
		"twice within a list":  {strings.Replace(good, `{"k":`, `{"k":[{"n":1,"n":2}],"j":`, 1), "duplicate field on line 1"},
		"an escaped twin":      {strings.Replace(good, "{", `{"princip\u0061l":"user:mallory",`, 1), "duplicate field on line 1"},
		"a closing bracket":    {good + "]", "unparseable line 1"},
		"a closing brace":      {good + "}", "unparseable line 1"},
	} {
		if c.line == good {
			t.Fatalf("%s: nothing was forged", name)
		}
		res := verifyLines(t, []string{c.line}, nil)
		if res.OK || res.Reason != c.reason || res.FirstBadSeq == nil || *res.FirstBadSeq != 1 {
			t.Errorf("%s: %+v", name, res)
		}
	}
	// The same name in different objects is no duplicate.
	fields := baseFields(1, genesisHash)
	fields["detail"] = map[string]any{"seq": num("1"), "list": []any{map[string]any{"k": num("1")}, map[string]any{"k": nil}}}
	line, _ := signRecord(t, fields)
	if res := verifyLines(t, []string{line}, nil); !res.OK {
		t.Errorf("names repeated across objects: %+v", res)
	}
}

// How a line is cut and spelled changes no verdict but the ones it should.
func TestAuditLogLines(t *testing.T) {
	good, hash := signRecord(t, baseFields(1, genesisHash))
	next, _ := signRecord(t, baseFields(2, hash))
	long := baseFields(1, genesisHash)
	long["detail"] = map[string]any{"text": strings.Repeat("a", 17<<20)}
	longLine, _ := signRecord(t, long)
	for name, row := range map[string]struct {
		log    string
		count  int
		reason string
	}{
		"CRLF":                    {good + "\r\n" + next + "\r\n", 2, ""},
		"CR":                      {good + "\r" + next, 2, ""},
		"a line of 17 MiB":        {longLine, 1, ""},
		"an escaped backslash":    {strings.Replace(good, "{", `{"\\ud800":1,`, 1), 1, "malformed record"},
		"a high and no low":       {strings.Replace(good, "{", `{"\ud800\u0041":1,`, 1), 0, "unparseable line 1"},
		"a high and a newline":    {strings.Replace(good, "{", `{"\ud800\n":1,`, 1), 0, "unparseable line 1"},
		"the last high":           {strings.Replace(good, "{", `{"\uDBFF\uDFFF":1,`, 1), 1, "malformed record"},
		"the first past the lows": {strings.Replace(good, "{", `{"\uE000":1,`, 1), 1, "malformed record"},
		"the last before":         {strings.Replace(good, "{", `{"\uD7FF":1,`, 1), 1, "malformed record"},
		"the last low, alone":     {strings.Replace(good, "{", `{"\udfff":1,`, 1), 0, "unparseable line 1"},
	} {
		if res := verifyBytes(t, []byte(row.log), nil); res.Count != row.count || res.Reason != row.reason {
			t.Errorf("%s: %+v", name, res)
		}
	}
}
