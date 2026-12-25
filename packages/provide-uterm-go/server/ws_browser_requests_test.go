//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package server

import (
	"strings"
	"testing"

	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/controlchannel"
)

// asked takes away what the worker was sent, by type.
func (f *fakeWorkerWS) asked(t *testing.T) string {
	t.Helper()
	f.mu.Lock()
	defer f.mu.Unlock()
	var types []string
	for _, payload := range f.sent {
		chunks, err := controlchannel.NewDecoder(controlchannel.DecoderOptions{}).Feed(payload)
		if err != nil {
			t.Fatal(err)
		}
		for _, chunk := range chunks {
			if control, ok := chunk.(controlchannel.ControlChunk); ok {
				types = append(types, control.Control["type"].(string))
			}
		}
	}
	f.sent = nil
	return strings.Join(types, " ")
}

// While somebody holds the hijack, only they may ask the worker for anything: a
// snapshot for another browser would disturb what they wait for. The analysis is
// theirs alone. The controls of HTTP inspection are for who may type.
func TestWhoMayAskTheWorker(t *testing.T) {
	d := newDashboard(t, nil)
	worker := &fakeWorkerWS{}
	if _, err := d.hub.RegisterWorker(d.ctx, "w1", worker); err != nil {
		t.Fatal(err)
	}
	requests := []string{"snapshot_req", "analyze_req", "http_action", "http_intercept_toggle", "http_inspect_toggle"}
	ask := func(who, subject, want string, first ...string) {
		t.Helper()
		b := d.browser(subject)
		for _, msg := range first {
			d.does(b, map[string]any{"type": msg})
		}
		worker.asked(t)
		for _, msg := range requests[1:] {
			b.send(t, d.ctx, map[string]any{"type": msg, "id": "r1"})
		}
		d.does(b, map[string]any{"type": requests[0]}) // which ends with a ping: ten a second are let through
		if got := worker.asked(t); got != want {
			t.Errorf("%s: the worker was asked %q, want %q", who, got, want)
		}
	}
	ask("nobody has the hijack", "ann", "snapshot_req")
	ask("who has it", "bob", "analyze_req http_action http_intercept_toggle http_inspect_toggle snapshot_req", "hijack_request")
	ask("who has it not", "cid", "")

	d, worker = newDashboard(t, nil), &fakeWorkerWS{}
	if _, err := d.hub.RegisterWorker(d.ctx, "w1", worker); err != nil {
		t.Fatal(err)
	}
	if _, _, err := d.hub.SetInputMode(d.ctx, "w1", "open"); err != nil {
		t.Fatal(err)
	}
	ask("an open session", "ann", "http_action http_intercept_toggle http_inspect_toggle snapshot_req")
}
