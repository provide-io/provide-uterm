//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package audit

import (
	"bytes"
	"encoding/json"
	"errors"
	"io"
	"os"
	"strconv"
	"strings"
	"sync"

	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/ctrlmsg"
)

// Event is what somebody did.
type Event struct {
	// Action is what was done, dot-delimited: "session.create".
	Action string
	// Principal is who did it, by subject, which is a name within TenantID.
	Principal string
	TenantID  *string
	// SessionID is the session or tunnel it was done to, if any, and SessionTenantID the
	// tenant that is of.
	SessionID       string
	SessionTenantID *string
	// SourceIP is where the request came from.
	SourceIP string
	Detail   map[string]any
}

// Clock dates records: the wall clock, and one that is never set back, both in
// seconds.
type Clock interface {
	Wall() float64
	Monotonic() float64
}

// Chain appends events to a file that only its owner can read. Each record holds
// the hash of the one before it, so that Verify finds any that was changed, left
// out or put in. Port of audit_chain.AuditChain.
type Chain struct {
	path  string
	clock Clock
	open  func(path string) (logFile, error)

	mu   sync.Mutex
	head Head
	// tornAt is where the whole records end, if a part of one is behind them.
	tornAt *int64
}

// logFile is what a Chain does with its file.
type logFile interface {
	io.Closer
	io.StringWriter
	Chmod(mode os.FileMode) error
	Stat() (os.FileInfo, error)
	Sync() error
	Truncate(size int64) error
}

const ownerOnly = 0o600

func openLog(path string) (logFile, error) {
	return os.OpenFile(path, os.O_WRONLY|os.O_APPEND|os.O_CREATE, ownerOnly) //nolint:gosec // the operator's own setting
}

// NewChain continues the log at path after head; the zero Head starts one.
func NewChain(path string, head Head, clock Clock) *Chain {
	if head == (Head{}) {
		head.Hash = GenesisHash
	}
	return &Chain{path: path, clock: clock, open: openLog, head: head}
}

// Head is the last record's number and hash.
func (c *Chain) Head() Head {
	c.mu.Lock()
	defer c.mu.Unlock()
	return c.head
}

// Append writes e and returns once it is on the disk.
func (c *Chain) Append(e Event) error {
	c.mu.Lock()
	defer c.mu.Unlock()
	record := map[string]any{
		"seq":               json.Number(strconv.FormatInt(c.head.Seq+1, 10)),
		"ts":                json.Number(floatRepr(c.clock.Wall())),
		"mono_ns":           json.Number(strconv.FormatInt(int64(c.clock.Monotonic()*1e9), 10)),
		"action":            e.Action,
		"principal":         e.Principal,
		"tenant_id":         orNull(e.TenantID),
		"session_id":        e.SessionID,
		"session_tenant_id": orNull(e.SessionTenantID),
		"source_ip":         e.SourceIP,
		"detail":            recordable(e.Detail),
		"prev_hash":         c.head.Hash,
	}
	payload, _ := canonicalPayload(record) // recordable has seen to it that there is one
	hash := computeRecordHash(payload)
	record["record_hash"] = hash
	if err := c.write(line(record)); err != nil {
		return err
	}
	c.head = Head{Seq: c.head.Seq + 1, Hash: hash}
	return nil
}

// orNull is a text that may be missing, as a record holds it.
func orNull(text *string) any {
	if text == nil {
		return nil
	}
	return *text
}

// write appends text to the file. It is opened for each record: the append then
// lands at its end even where another process writes to it. Behind half a line no
// record could be read, so one that was not written whole is taken back; until it
// is, nothing is written.
func (c *Chain) write(text string) error {
	f, err := c.open(c.path)
	if err != nil {
		return err
	}
	defer func() { _ = f.Close() }()
	// One that was there before may be readable to others.
	err = f.Chmod(ownerOnly)
	if err == nil && c.tornAt != nil {
		err = c.takeBack(f, *c.tornAt)
	}
	var before os.FileInfo
	if err == nil {
		before, err = f.Stat()
	}
	if err != nil {
		return err
	}
	_, err = f.WriteString(text)
	if err == nil {
		err = f.Sync()
	}
	if err != nil {
		return errors.Join(err, c.takeBack(f, before.Size()))
	}
	return nil
}

// takeBack leaves the first size bytes of f, now or before the next record.
func (c *Chain) takeBack(f logFile, size int64) error {
	c.tornAt = &size
	err := f.Truncate(size)
	if err == nil {
		c.tornAt = nil
	}
	return err
}

// line is a record as a line of the log, its fields in the reference's order.
func line(record map[string]any) string {
	var b strings.Builder
	separator := "{"
	for _, key := range recordKeys {
		b.WriteString(separator)
		separator = ","
		EncodeString(&b, key)
		b.WriteByte(':')
		_ = encode(&b, record[key]) // the payload was encoded from the same values
	}
	b.WriteString("}\n")
	return b.String()
}

// recordable is detail as whoever reads the record will find it. Some of it is
// what a client sent, and one line that Verify cannot read spoils the log: a
// detail that has no form a record can hold is written as its text.
func recordable(detail map[string]any) map[string]any {
	const recordItself = 1
	given := map[string]any{}
	if len(detail) == 0 {
		return given
	}
	raw, err := json.Marshal(detail)
	if err != nil {
		return map[string]any{"unrepresentable": "it has no JSON form"}
	}
	dec := json.NewDecoder(bytes.NewReader(raw))
	dec.UseNumber()
	_ = dec.Decode(&given) // it was encoded just now
	if nestsDeeper(given, maxRecordDepth-recordItself) || encode(&strings.Builder{}, given) != nil {
		text, _ := ctrlmsg.CanonicalJSON(given) // which has a form for all that was decoded
		return map[string]any{"unrepresentable": text}
	}
	return given
}
