//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package hub

import (
	"bytes"
	"context"
	"errors"
	"log/slog"
	"strings"
	"testing"
)

// roundsClock lets a sleeper wake as often as rounds says, then holds it until
// its context ends.
type roundsClock struct {
	Clock
	slept  chan float64
	rounds int
}

func (c *roundsClock) Sleep(ctx context.Context, seconds float64) error {
	c.slept <- seconds
	if c.rounds--; c.rounds >= 0 {
		return nil
	}
	<-ctx.Done()
	return ctx.Err()
}

// Every connection is judged once an interval, a round that fails is no reason
// to stop, and the hub's shutdown ends it.
func TestTheBehavioralAuditGoesOn(t *testing.T) {
	var log bytes.Buffer
	clock := &roundsClock{Clock: NewRealClock(), slept: make(chan float64), rounds: 2}
	h := NewTermHub(TermHubConfig{
		BehavioralAuditGate: failingAuditGate{errors.New("gate down")}, BehavioralAuditIntervalS: 7,
		Clock: clock, Logger: slog.New(slog.NewTextHandler(&log, nil)),
	})
	registerWorkerState(h, "w1", &fakeWorkerWS{}).Browsers[newBrowserWS("b")] = "viewer"
	h.StartBehavioralAudit()
	for range 3 {
		mustEqual(t, <-clock.slept, 7, "the interval")
	}
	mustEqual(t, h.Shutdown(), 1, "tasks cancelled")
	mustEqual(t, strings.Count(log.String(), "behavioral_audit_loop_error"), 2, "rounds that failed")
}

// A close frame has room for 123 bytes, and the decision is the webhook's.
func TestADenialClosesWithAReasonThatFits(t *testing.T) {
	blank, long := "", strings.Repeat("x", 122)+"é"
	for given, want := range map[*string]string{&blank: "Behavioral anomaly", &long: strings.Repeat("x", 122)} {
		h, _ := newTestHub(t, func(c *TermHubConfig) { c.BehavioralAuditGate = denyGate{reason: given} })
		ws := newBrowserWS("b")
		registerWorkerState(h, "w1", &fakeWorkerWS{}).Browsers[ws] = "operator"
		mustEqual(t, h.Router.AuditAllBrowsers(bg()), nil, "audit err")
		mustEqual(t, ws.closeCode, 1008, "close code")
		mustEqual(t, ws.closeMsg, want, "close reason")
	}
}

// Tasks that have ended are not kept until the shutdown.
func TestEndedTasksAreForgotten(t *testing.T) {
	var tasks BackgroundTasks
	ended := make(chan error, 1)
	ended <- errors.New("over")
	cancelled := false
	tasks.Add(func() { cancelled = true }, ended)
	running := make(chan error, 1)
	tasks.Add(func() { running <- context.Canceled }, running)
	mustTrue(t, cancelled, "the ended task's context")
	another := make(chan error, 1)
	tasks.Add(func() { another <- context.Canceled }, another)
	mustEqual(t, tasks.shutdown(), 2, "tasks cancelled")
}
