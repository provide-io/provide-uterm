//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package hub

import (
	"context"
	"testing"
	"testing/synctest"
	"time"
)

func TestRealClockMonotonicIncreasesAndWall(t *testing.T) {
	synctest.Test(t, func(t *testing.T) {
		c := NewRealClock()
		m0, w0 := c.Monotonic(), c.Wall()
		synctest.Sleep(1250 * time.Millisecond)
		mustEqual(t, c.Monotonic()-m0, 1.25, "monotonic elapsed seconds")
		mustEqual(t, c.Wall()-w0, 1.25, "wall elapsed seconds")
	})
}

func TestRealClockSleep(t *testing.T) {
	synctest.Test(t, func(t *testing.T) {
		c := NewRealClock()
		mustTrue(t, c.Sleep(context.Background(), 0.001) == nil, "short sleep completes")

		// Non-positive sleep returns immediately (ctx err, nil here).
		mustTrue(t, c.Sleep(context.Background(), 0) == nil, "zero sleep no error")

		ctx, cancel := context.WithCancel(t.Context())
		cancel()
		mustTrue(t, c.Sleep(ctx, 10) == context.Canceled, "cancelled sleep errors")
		mustEqual(t, c.Monotonic(), 0.001, "zero and cancelled sleeps do not advance time")

		ctx, cancel = context.WithCancel(t.Context())
		defer cancel()
		done := make(chan error, 1)
		go func() { done <- c.Sleep(ctx, 10) }()
		synctest.Sleep(10*time.Second - time.Nanosecond)
		select {
		case err := <-done:
			t.Fatalf("sleep ended early: %v", err)
		default:
		}
		cancel()
		synctest.Wait()
		select {
		case err := <-done:
			if err != context.Canceled {
				t.Fatalf("sleep returned %v", err)
			}
		default:
			t.Fatal("sleep still blocked after cancellation")
		}
	})
}

func TestManualClock(t *testing.T) {
	c := NewManualClock(5000)
	mustEqual(t, c.Wall(), 5000.0, "wall")
	mustEqual(t, c.Monotonic(), 0.0, "mono starts 0")
	c.SetMonotonic(100)
	c.SetWall(200)
	c.SetStep(2)
	mustEqual(t, c.Monotonic(), 100.0, "set mono")
	mustEqual(t, c.Wall(), 200.0, "set wall")
	mustTrue(t, c.Sleep(context.Background(), 0.5) == nil, "sleep no error")
	mustEqual(t, c.Monotonic(), 102.0, "advanced by step")
	mustDeepEqual(t, c.Sleeps(), []float64{0.5}, "recorded sleep arg")
}

func TestOrDefaultClock(t *testing.T) {
	c := NewManualClock(1)
	mustTrue(t, orDefaultClock(c) == c, "passes through non-nil")
	mustTrue(t, orDefaultClock(nil) != nil, "nil -> real clock")
}

func TestLoggerOrDefault(t *testing.T) {
	l := discardLogger()
	protected := loggerOrDefault(l)
	mustTrue(t, protected != l && loggerOrDefault(protected) == protected, "protect the supplied handler once")
	mustTrue(t, loggerOrDefault(nil) != nil, "nil -> default")
}
