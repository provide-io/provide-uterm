//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package bridge

import (
	"context"
	"slices"
	"testing"
	"testing/synctest"
	"time"
)

func TestHeartbeatCadenceAndCancellation(t *testing.T) {
	synctest.Test(t, func(t *testing.T) {
		const interval = 15 * time.Second
		b := New(Config{Worker: &mockWorker{}, WorkerID: "w", HeartbeatInterval: interval})
		ctx, cancel := context.WithCancel(t.Context())
		defer cancel()
		go b.heartbeatLoop(ctx, cancel)
		for tick := 1; tick <= 3; tick++ {
			synctest.Sleep(interval - time.Nanosecond)
			if len(b.sendQ) != 0 {
				t.Fatalf("heartbeat %d arrived early", tick)
			}
			synctest.Sleep(time.Nanosecond)
			if len(b.sendQ) != 1 {
				t.Fatalf("tick %d: got %d frames, want 1", tick, len(b.sendQ))
			}
			f := <-b.sendQ
			if f.isTerm || f.control["type"] != "heartbeat" || f.control["ts"] != nowTS() {
				t.Fatalf("tick %d: unexpected frame %+v", tick, f)
			}
		}
		cancel()
		synctest.Sleep(2 * interval)
		if len(b.sendQ) != 0 {
			t.Fatal("heartbeat after cancellation")
		}
	})
}

func TestReconnectBackoffAndStop(t *testing.T) {
	synctest.Test(t, func(t *testing.T) {
		// A hostless URL fails in net/http before any socket is opened.
		// The bridge treats the ws scheme as retryable.
		observer := &recordingObserver{}
		b := New(Config{Worker: &mockWorker{}, WorkerID: "w", ManagerURL: "ws:///missing-host", Observer: observer})
		b.Start(t.Context())
		defer b.Stop()
		synctest.Wait()
		want := []string{"attempt", "ended error"}
		check := func() {
			t.Helper()
			if got := observer.snapshot(); !slices.Equal(got, want) {
				t.Fatalf("attempts: got %v, want %v", got, want)
			}
		}
		check()
		// The final delay repeats once the schedule is exhausted.
		for _, seconds := range []time.Duration{1, 2, 5, 10, 30, 30} {
			synctest.Sleep(seconds*time.Second - time.Nanosecond)
			check()
			synctest.Sleep(time.Nanosecond)
			want = append(want, "attempt", "ended error")
			check()
		}
		stoppedAt := time.Now()
		b.Stop()
		if time.Since(stoppedAt) != 0 {
			t.Fatal("Stop waited for backoff")
		}
		synctest.Sleep(time.Minute)
		check()
	})
}

// A failed recording write ends the connection. Both loops share the
// connection context, so even a heartbeat already scheduled must stop.
func TestSettleTickFailureCancelsHeartbeat(t *testing.T) {
	synctest.Test(t, func(t *testing.T) {
		b, _ := pushingBridge(time.Hour)
		observer := &recordingObserver{}
		b.observer = observer
		b.settleTick = time.Second
		b.heartbeatInterval = 3 * time.Second
		ctx, cancel := context.WithCancel(t.Context())
		defer cancel()
		go b.heartbeatLoop(ctx, cancel)
		go b.settleLoop(ctx, cancel)
		synctest.Sleep(b.settleTick - time.Nanosecond)
		if len(observer.settledScreens()) != 0 {
			t.Fatal("screen offered before the first tick")
		}
		synctest.Sleep(time.Nanosecond)
		if got := observer.settledScreens(); len(got) != 1 || got[0]["screen"] != "now" {
			t.Fatalf("first recording tick: %v", got)
		}
		observer.mu.Lock()
		observer.failOn = "RecordSettledScreen"
		observer.mu.Unlock()
		synctest.Sleep(b.settleTick)
		if ctx.Err() != context.Canceled || b.connErr() != errObserver {
			t.Fatalf("recording failure: context %v, connection %v", ctx.Err(), b.connErr())
		}
		synctest.Sleep(2 * b.heartbeatInterval)
		if len(b.sendQ) != 0 {
			t.Fatal("heartbeat after recording failure")
		}
	})
}
