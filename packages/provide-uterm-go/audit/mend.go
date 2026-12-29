//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package audit

import (
	"bytes"
	"encoding/json"
	"errors"
	"fmt"
	"io"
	"os"
	"strings"
	"unicode/utf8"
)

// mend sees to it that the next record does not go on with the last line of the
// log at path. What a crash left there half written, as isTorn tells, is cut off
// and returned; any other line without an end gets one. Port of
// audit_chain.cut_torn_record and end_last_line.
func mend(path string, isTorn func(before, last []byte) bool) ([]byte, error) {
	log, err := os.OpenFile(path, os.O_RDWR|os.O_APPEND, 0) //nolint:gosec // the operator's own setting
	if err != nil {
		return nil, err
	}
	defer func() { _ = log.Close() }()
	text, err := io.ReadAll(log)
	end := bytes.LastIndexByte(text, '\n') + 1
	before, last := text[:end], text[end:]
	var torn []byte
	switch {
	case err != nil, len(last) == 0:
		return nil, err
	case isTorn(before, last):
		if err = log.Truncate(int64(end)); err == nil {
			torn = last
		}
	default:
		_, err = log.WriteString("\n")
	}
	return torn, errors.Join(err, log.Sync())
}

// tornRecord returns what tells the record that a crash left half written: it is
// the beginning of the next one, behind records that verify and go through
// checkpoint. Anything else that is wrong with a log is no crash of ours.
func tornRecord(checkpoint *Head) func(before, last []byte) bool {
	return func(before, last []byte) bool {
		result := verifyLog(before, nil, checkpoint)
		next := int64(1)
		if result.HeadSeq != nil {
			next += *result.HeadSeq
		}
		begin := fmt.Appendf(nil, `{"seq":%d,"ts":`, next)
		common := min(len(begin), len(last))
		return result.OK && bytes.Equal(last[:common], begin[:common]) && mayGoOn(last)
	}
}

// mayGoOn reports whether text may be a part of an object that was written to
// here: it is no whole JSON, and only its last character may be cut. Port of
// audit_chain._may_go_on.
func mayGoOn(text []byte) bool {
	for rest := text; len(rest) > 0; {
		char, size := utf8.DecodeRune(rest)
		if char == utf8.RuneError && size == 1 {
			return !utf8.FullRune(rest)
		}
		rest = rest[size:]
	}
	var value any
	err := json.Unmarshal(text, &value)
	// No record of ours nests too deep to be read, so this is no part of one.
	return err != nil && !strings.Contains(err.Error(), "exceeded max depth")
}
