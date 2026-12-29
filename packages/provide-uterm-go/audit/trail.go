//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package audit

import (
	"bytes"
	"context"
	"errors"
	"io/fs"
	"log/slog"
	"os"
	"regexp"
	"time"

	cp "github.com/provide-io/provide-uterm/packages/provide-uterm-go/controlplane"
	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/internal/diagnostics"
)

// HeadStore keeps the head of the chain where whoever can write to the log
// cannot reach it. A log that was cut short verifies by itself, and only the
// head tells. The control plane is one.
type HeadStore interface {
	GetAuditHead(ctx context.Context) (*cp.AuditHead, error)
	SetAuditHead(ctx context.Context, seq int64, recordHash string) error
}

// fingerprint is that of an SSH key, whole.
var fingerprint = regexp.MustCompile(`(SHA256:[A-Za-z0-9+/]{32})[A-Za-z0-9+/]{11}([^A-Za-z0-9+/]|$)`)

// LegibleFingerprints is text as a log can hold it: the first 32 of the 43 characters of
// each key's fingerprint. A whole one looks like a secret, and what cleans logs would
// write *** in its place.
func LegibleFingerprints(text string) string { return fingerprint.ReplaceAllString(text, "$1...$2") }

// legible is detail with the fingerprints in its texts cut short.
func legible(detail map[string]any) map[string]any {
	shown := make(map[string]any, len(detail))
	for name, value := range detail {
		if text, ok := value.(string); ok {
			value = LegibleFingerprints(text)
		}
		shown[name] = value
	}
	return shown
}

// Trail records what is done to the server: always in the structured log, and in
// a Chain once one is opened. Port of audit.audit_event.
type Trail struct {
	logger *slog.Logger
	chain  *Chain
}

// NewTrail records into logger.
func NewTrail(logger *slog.Logger) *Trail { return &Trail{logger: logger} }

// Record writes e down. What was done is done, so a chain that cannot be written
// is a warning and no error.
func (t *Trail) Record(e Event) {
	if e.Detail == nil {
		e.Detail = map[string]any{}
	}
	t.logger.Info("audit_event", "action", e.Action, "principal", e.Principal, "tenant_id", orNull(e.TenantID),
		"session_id", e.SessionID, "session_tenant_id", orNull(e.SessionTenantID), "source_ip", e.SourceIP, "detail", legible(e.Detail))
	if t.chain == nil {
		return
	}
	if err := t.chain.Append(e); err != nil {
		diagnostics.Protect(t.logger).Warn("audit_chain_append_failed", "action", e.Action, "error", err)
	}
}

// Open continues the chain at path, before anything is recorded. A log that was
// altered, or does not go through the head that heads keeps, is an alarm, and the
// server starts all the same: refusing to would let whoever can write to the log
// keep the server down. A record that a crash left half written is cut off, and
// what there was of it recorded. Port of factory_components.resume_audit_chain.
func (t *Trail) Open(ctx context.Context, path string, heads HeadStore, clock Clock) error {
	kept, err := heads.GetAuditHead(ctx)
	if err != nil {
		return err
	}
	var checkpoint *Head
	if kept != nil && kept.Seq != 0 { // a run that recorded nothing leaves 0 behind
		checkpoint = &Head{Seq: kept.Seq, Hash: kept.RecordHash}
	}
	log, err := os.Open(path) //nolint:gosec // the operator's own setting
	if err == nil {
		_ = log.Close()
	} else if !errors.Is(err, fs.ErrNotExist) {
		return err // it cannot be judged, and must not be continued as if it were new
	}
	// A record is on the disk before its head is kept, so after a crash the log
	// goes on past that head.
	result := VerifyThrough(path, checkpoint)
	var torn []byte
	if err == nil {
		var failed error
		if torn, failed = mend(path, tornRecord(checkpoint)); failed != nil {
			diagnostics.Protect(t.logger).Warn("audit_chain_not_mended", "error", failed)
		}
	}
	if torn != nil {
		diagnostics.Protect(t.logger).Warn("audit_chain_torn_record_cut", "bytes", len(torn), "reason", "the last run did not shut down cleanly")
		result = VerifyThrough(path, checkpoint)
	}
	if !result.OK && (checkpoint != nil || err == nil) {
		diagnostics.Protect(t.logger).Error("audit_chain_integrity_alarm", "reason", result.Reason, "first_bad_seq", number(result.FirstBadSeq))
		t.Record(Event{Action: "audit.chain_integrity_alarm", Detail: map[string]any{
			"reason": result.Reason, "first_bad_seq": number(result.FirstBadSeq),
		}})
	}
	head := Head{Hash: GenesisHash}
	if result.HeadSeq != nil {
		head = Head{Seq: *result.HeadSeq, Hash: *result.HeadHash}
	}
	if result.OK && checkpoint != nil && head.Seq > checkpoint.Seq {
		// No proof of a crash: whoever can write the file can append to it too.
		diagnostics.Protect(t.logger).Warn("audit_chain_ahead_of_checkpoint", "checkpoint_seq", checkpoint.Seq, "head_seq", head.Seq,
			"reason", "the last run did not shut down cleanly")
	}
	t.chain = NewChain(path, head, clock)
	if torn != nil {
		text := bytes.ToValidUTF8(torn, []byte("\ufffd"))
		t.Record(Event{Action: "audit.torn_record_cut", Detail: map[string]any{"text": string(text)}})
	}
	return t.keep(ctx, heads)
}

func number(seq *int64) any {
	if seq == nil {
		return nil
	}
	return *seq
}

func (t *Trail) keep(ctx context.Context, heads HeadStore) error {
	head := t.chain.Head()
	return heads.SetAuditHead(ctx, head.Seq, head.Hash)
}

// KeepHead stores the head of the chain that was opened at every interval, and
// once more when the function it returns is called. Port of
// factory_sweeps.checkpoint_audit_head and of the flush at shutdown.
func (t *Trail) KeepHead(heads HeadStore, interval time.Duration) (stop func()) {
	keep := func() {
		if err := t.keep(context.Background(), heads); err != nil {
			diagnostics.Protect(t.logger).Error("audit_head_checkpoint_error", "error", err)
		}
	}
	ending, ended := make(chan struct{}), make(chan struct{})
	go func() {
		defer close(ended)
		ticker := time.NewTicker(interval)
		defer ticker.Stop()
		for {
			select {
			case <-ending:
				keep()
				return
			case <-ticker.C:
				keep()
			}
		}
	}()
	return func() {
		close(ending)
		<-ended
	}
}
