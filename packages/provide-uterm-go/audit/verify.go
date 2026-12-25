//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package audit

import (
	"crypto/sha256"
	"encoding/hex"
	"encoding/json"
	"errors"
	"fmt"
	"os"
	"regexp"
	"strings"
	"unicode/utf8"
)

// GenesisHash is the prev_hash of the very first record in a chain (64 hex
// zeros — same width as a real sha256 digest). Mirrors audit_chain.GENESIS_HASH.
const GenesisHash = "0000000000000000000000000000000000000000000000000000000000000000"

// recordKeys are the fields of every audit record: all of them and no others.
// Mirrors _RECORD_KEYS.
var recordKeys = []string{
	"seq", "ts", "mono_ns", "action", "principal",
	"session_id", "source_ip", "detail", "prev_hash", "record_hash",
}

// payloadKeys are the fields covered by the record hash (every field EXCEPT the
// record's own hash). Mirrors _canonical_payload.
var payloadKeys = []string{
	"seq", "ts", "mono_ns", "action", "principal",
	"session_id", "source_ip", "detail", "prev_hash",
}

// Result is the outcome of verifying an audit chain. Mirrors VerifyResult.
type Result struct {
	OK          bool
	Count       int
	HeadSeq     *int64
	HeadHash    *string
	FirstBadSeq *int64
	Reason      string
}

// Head is an optional (seq, hash) head assertion.
type Head struct {
	Seq  int64
	Hash string
}

// computeRecordHash returns the sha256 hex digest of a canonical payload.
func computeRecordHash(payload []byte) string {
	sum := sha256.Sum256(payload)
	return hex.EncodeToString(sum[:])
}

// canonicalPayload deterministically serializes every payload field of a parsed
// record (record_hash excluded) exactly as CPython's
//
//	json.dumps(subset, sort_keys=True, separators=(",",":"), ensure_ascii=False, default=str)
//
// would. This is THE parity surface: the record hash is a sha256 over these
// bytes, so a single byte of divergence makes a valid log look tampered.
//
// Parity resolution (see auditchain_test.go differential test): the Python
// chain does NOT hash the raw JSONL line — it re-serializes a sorted subset. But
// json.dumps of a value parsed back from the line is byte-identical to the
// line's own rendering (shortest-round-trip float repr is stable), so numbers
// are reproduced by parsing them as json.Number and re-rendering through Python's
// repr() algorithm (floatRepr). default=str never fires here because a
// parsed JSONL value is already JSON-native.
func canonicalPayload(record map[string]any) ([]byte, error) {
	subset := make(map[string]any, len(payloadKeys))
	for _, k := range payloadKeys {
		subset[k] = record[k]
	}
	var b strings.Builder
	if err := encode(&b, subset); err != nil {
		return nil, err
	}
	return []byte(b.String()), nil
}

// lineEnds makes every line end one, as Python reads a text file.
var lineEnds = strings.NewReplacer("\r\n", "\n", "\r", "\n")

// maxRecordDepth is how deep a record may nest, itself included, so that no line
// can exhaust the stack of whoever checks the log. Mirrors MAX_RECORD_DEPTH.
const maxRecordDepth = 64

// Verify verifies an on-disk JSONL audit log. Every log gets a verdict:
// a line that is not UTF-8, not JSON, holds a lone surrogate or a number that is
// not finite, or nests deeper than maxRecordDepth is an "unparseable line". With a head, the log has to end
// at it. Mirrors verify_audit_log.
func Verify(path string, head *Head) Result { return verifyFile(path, head, nil) }

// VerifyThrough is Verify for a log that once ended at checkpoint and may have
// gone on since: one of its records has to be that one.
func VerifyThrough(path string, checkpoint *Head) Result { return verifyFile(path, nil, checkpoint) }

func verifyFile(path string, head, checkpoint *Head) Result {
	log, err := os.ReadFile(path) //nolint:gosec // path is an operator-supplied audit log
	if err != nil {
		return Result{Reason: "audit log not found"}
	}
	return verifyLog(log, head, checkpoint)
}

func verifyLog(log []byte, head, checkpoint *Head) Result {
	var records []map[string]any
	lineNo := 0
	for line := range strings.SplitSeq(lineEnds.Replace(string(log)), "\n") {
		lineNo++
		line = strings.TrimSpace(line)
		if line == "" {
			continue
		}
		rec, perr := parseRecordLine(line)
		if perr != nil {
			bad := int64(lineNo)
			what := "unparseable line"
			if errors.Is(perr, errDuplicateField) {
				what = "duplicate field on line"
			}
			return Result{Count: len(records), FirstBadSeq: &bad, Reason: fmt.Sprintf("%s %d", what, lineNo)}
		}
		records = append(records, rec)
	}
	return verifyRecords(records, head, checkpoint)
}

// errDuplicateField: a JSON object names one field twice.
var errDuplicateField = errors.New("a field is given twice")

// parseRecordLine decodes one JSONL line into a map, preserving number tokens
// as json.Number (Python's json.loads keeps the int/float distinction, which is
// load-bearing for canonical re-serialization). A name given twice in one object
// is refused: only one of the two would be hashed, and readers differ on which.
// So is what has no UTF-8 form to hash: this decoder would read U+FFFD instead,
// and the record would be judged for a text it does not hold.
func parseRecordLine(line string) (map[string]any, error) {
	if !utf8.ValidString(line) || !json.Valid([]byte(line)) {
		return nil, errors.New("not one JSON value in UTF-8")
	}
	dec := json.NewDecoder(strings.NewReader(line))
	dec.UseNumber()
	v, err := decodeUnique(dec)
	if err != nil {
		return nil, err
	}
	m, ok := v.(map[string]any)
	if !ok {
		return nil, errors.New("record is not an object")
	}
	// A number as large as 1e999 has none either.
	if nestsDeeper(m, maxRecordDepth) || hasLoneSurrogate(line) || encode(&strings.Builder{}, m) != nil {
		return nil, errors.New("no canonical form")
	}
	return m, nil
}

// nestsDeeper reports whether value holds more than limit containers inside one
// another, itself included.
func nestsDeeper(value any, limit int) bool {
	switch v := value.(type) {
	case map[string]any:
		for _, item := range v {
			if nestsDeeper(item, limit-1) {
				return true
			}
		}
		return limit < 1
	case []any:
		for _, item := range v {
			if nestsDeeper(item, limit-1) {
				return true
			}
		}
		return limit < 1
	}
	return false
}

// escapes matches one JSON escape, a surrogate pair as one.
var escapes = regexp.MustCompile(`(?i)\\(?:ud[89ab][0-9a-f]{2}\\ud[c-f][0-9a-f]{2}|u[0-9a-f]{4}|.)`)

// hasLoneSurrogate reports whether line, which is valid JSON, escapes half of a
// character ("\ud800").
func hasLoneSurrogate(line string) bool {
	for _, escape := range escapes.FindAllString(line, -1) {
		if len(escape) == 6 && strings.EqualFold(escape[1:3], "ud") && escape[3] > '7' {
			return true
		}
	}
	return false
}

// decodeUnique reads the next value of dec, which holds valid JSON, refusing an
// object that gives a name twice.
func decodeUnique(dec *json.Decoder) (any, error) {
	token, _ := dec.Token() // valid JSON always has the next token
	switch token {
	case json.Delim('{'):
		object := map[string]any{}
		for dec.More() {
			key, _ := dec.Token()
			name, _ := key.(string)
			if _, twice := object[name]; twice {
				return nil, errDuplicateField
			}
			value, err := decodeUnique(dec)
			if err != nil {
				return nil, err
			}
			object[name] = value
		}
		_, _ = dec.Token()
		return object, nil
	case json.Delim('['):
		array := []any{}
		for dec.More() {
			value, err := decodeUnique(dec)
			if err != nil {
				return nil, err
			}
			array = append(array, value)
		}
		_, _ = dec.Token()
		return array, nil
	}
	return token, nil
}

// verifyRecords verifies a sequence of parsed records forms an unbroken hash
// chain. Mirrors verify_records: the first record establishes the starting
// sequence; thereafter seq must strictly increment by 1, each prev_hash must
// equal the running hash, and each record_hash must equal the recomputed
// canonical hash. On the FIRST failure a non-ok result is returned. The last
// record has to be head, and some record checkpoint, where they are given.
func verifyRecords(records []map[string]any, head, checkpoint *Head) Result {
	prev := GenesisHash
	var expectedSeq int64
	haveExpected := false
	count := 0
	var lastSeq *int64
	var lastHash *string
	passed := checkpoint == nil

	for _, record := range records {
		count++
		if res, bad := checkRecordShape(record, count); bad {
			return res
		}
		seq, _ := recordSeq(record)
		if !haveExpected {
			expectedSeq = seq
			haveExpected = true
		}
		if seq != expectedSeq {
			s := seq
			return Result{Count: count, FirstBadSeq: &s, Reason: "non-contiguous sequence"}
		}
		if asStr(record["prev_hash"]) != prev {
			s := seq
			return Result{Count: count, FirstBadSeq: &s, Reason: "broken hash link"}
		}
		payload, err := canonicalPayload(record)
		if err != nil {
			s := seq
			return Result{Count: count, FirstBadSeq: &s, Reason: "malformed record"}
		}
		if computeRecordHash(payload) != asStr(record["record_hash"]) {
			s := seq
			return Result{Count: count, FirstBadSeq: &s, Reason: "record hash mismatch — content altered"}
		}
		rh := asStr(record["record_hash"])
		prev = rh
		sc := seq
		lastSeq, lastHash = &sc, &rh
		passed = passed || *checkpoint == Head{seq, rh}
		expectedSeq++
	}

	if head != nil {
		passed = passed && lastSeq != nil && Head{*lastSeq, *lastHash} == *head
	}
	if !passed {
		return Result{
			Count: count, HeadSeq: lastSeq, HeadHash: lastHash, FirstBadSeq: lastSeq,
			Reason: "head mismatch — log truncated or rolled back",
		}
	}
	return Result{OK: true, Count: count, HeadSeq: lastSeq, HeadHash: lastHash}
}

// checkRecordShape validates a record has exactly the record keys and an integer
// seq. The hash does not cover another field, so one was not written by us.
func checkRecordShape(record map[string]any, count int) (Result, bool) {
	for _, key := range recordKeys {
		if _, ok := record[key]; !ok {
			return Result{Count: count, FirstBadSeq: seqOf(record), Reason: "malformed record"}, true
		}
	}
	if _, ok := recordSeq(record); !ok || len(record) != len(recordKeys) {
		return Result{Count: count, FirstBadSeq: seqOf(record), Reason: "malformed record"}, true
	}
	return Result{}, false
}

// recordSeq extracts an integer seq. A float/exponential/boolean seq is not an
// integer (mirrors Python's isinstance(seq, int) and not isinstance(seq, bool)).
func recordSeq(record map[string]any) (int64, bool) {
	n, ok := record["seq"].(json.Number)
	if !ok {
		return 0, false
	}
	s := string(n)
	if strings.ContainsAny(s, ".eE") {
		return 0, false
	}
	v, err := n.Int64()
	if err != nil {
		return 0, false
	}
	return v, true
}

// seqOf best-effort extracts a record's seq for error reporting.
func seqOf(record map[string]any) *int64 {
	if v, ok := recordSeq(record); ok {
		return &v
	}
	return nil
}

func asStr(v any) string {
	s, _ := v.(string)
	return s
}
