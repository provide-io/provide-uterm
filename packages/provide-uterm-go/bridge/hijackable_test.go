//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package bridge

import (
	"context"
	"sync/atomic"
	"testing"
	"testing/synctest"
	"time"
)

// Ported from packages/provide-uterm-server/tests/bridge/test_base*.py.

func TestHijackableNotHijackedReturnsImmediately(t *testing.T) {
	h := NewHijackable(nil)
	if h.IsHijacked() {
		t.Fatal("should not be hijacked by default")
	}
	if err := h.AwaitIfHijacked(t.Context()); err != nil {
		t.Fatalf("await while not hijacked should return nil, got %v", err)
	}
}

func TestHijackableSetHijackedIdempotent(t *testing.T) {
	h := NewHijackable(nil)
	h.SetHijacked(false) // same as default → early return, no state change
	if h.IsHijacked() {
		t.Fatal("still not hijacked")
	}
	h.SetHijacked(true)
	h.SetHijacked(true) // idempotent
	if !h.IsHijacked() {
		t.Fatal("should be hijacked")
	}
}

func TestHijackableBlocksThenResumes(t *testing.T) {
	synctest.Test(t, func(t *testing.T) {
		h := NewHijackable(nil)
		h.SetHijacked(true)
		done := make(chan error, 1)
		go func() { done <- h.AwaitIfHijacked(t.Context()) }()

		synctest.Wait()
		select {
		case err := <-done:
			t.Fatalf("await should block while hijacked, returned %v", err)
		default:
		}

		h.SetHijacked(false)
		synctest.Wait()
		select {
		case err := <-done:
			if err != nil {
				t.Fatalf("await should return nil after resume, got %v", err)
			}
		default:
			t.Fatal("await did not return after resume")
		}
	})
}

func TestHijackableAwaitContextCancel(t *testing.T) {
	synctest.Test(t, func(t *testing.T) {
		h := NewHijackable(nil)
		h.SetHijacked(true)
		ctx, cancel := context.WithCancel(t.Context())
		done := make(chan error, 1)
		go func() { done <- h.AwaitIfHijacked(ctx) }()
		synctest.Wait()
		cancel()
		synctest.Wait()
		select {
		case err := <-done:
			if err == nil {
				t.Fatal("await should return ctx error on cancel")
			}
		default:
			t.Fatal("await did not observe cancellation")
		}
	})
}

func TestHijackableStepTokens(t *testing.T) {
	synctest.Test(t, func(t *testing.T) {
		h := NewHijackable(nil)
		// No-op when not hijacked.
		h.RequestStep(2)
		if h.StepTokens() != 0 {
			t.Fatal("request_step is a no-op when not hijacked")
		}
		h.SetHijacked(true)
		h.RequestStep(2)
		if h.StepTokens() != 2 {
			t.Fatalf("expected 2 tokens, got %d", h.StepTokens())
		}
		// Two checkpoint passes consume both tokens without blocking.
		if err := h.AwaitIfHijacked(t.Context()); err != nil {
			t.Fatal(err)
		}
		if err := h.AwaitIfHijacked(t.Context()); err != nil {
			t.Fatal(err)
		}
		if h.StepTokens() != 0 {
			t.Fatalf("expected 0 tokens after two passes, got %d", h.StepTokens())
		}
		// A third pass blocks again.
		blocked := make(chan error, 1)
		go func() { blocked <- h.AwaitIfHijacked(t.Context()) }()
		synctest.Wait()
		select {
		case err := <-blocked:
			t.Fatalf("third pass should block, returned %v", err)
		default:
		}
		h.SetHijacked(false)
		if err := <-blocked; err != nil {
			t.Fatalf("third pass after release: %v", err)
		}
	})
}

func TestHijackableRequestStepCapsAndFloors(t *testing.T) {
	h := NewHijackable(nil)
	h.SetHijacked(true)
	h.RequestStep(-5) // floored to 0
	if h.StepTokens() != 0 {
		t.Fatalf("negative checkpoints floored to 0, got %d", h.StepTokens())
	}
	h.RequestStep(1000) // capped at 100
	if h.StepTokens() != 100 {
		t.Fatalf("tokens capped at 100, got %d", h.StepTokens())
	}
	h.RequestStep(50) // stays capped
	if h.StepTokens() != 100 {
		t.Fatalf("tokens stay capped at 100, got %d", h.StepTokens())
	}
}

func TestHijackableCleanupHijack(t *testing.T) {
	h := NewHijackable(nil)
	h.SetHijacked(true)
	h.CleanupHijack() // resumes + stops (no) watchdog
	if h.IsHijacked() {
		t.Fatal("cleanup should resume")
	}
	// StopWatchdog is idempotent even when none is running.
	h.StopWatchdog()
}

func TestHijackableWatchdogFires(t *testing.T) {
	synctest.Test(t, func(t *testing.T) {
		h := NewHijackable(nil)
		var fires atomic.Int32
		h.StartWatchdog(WatchdogOptions{
			StuckTimeout:  time.Millisecond,
			CheckInterval: time.Millisecond,
			OnStuck:       func() { fires.Add(1) },
		})
		defer h.StopWatchdog()
		h.StartWatchdog(WatchdogOptions{StuckTimeout: time.Second, OnStuck: func() {}})
		// A requested shorter interval is floored to half a second.
		synctest.Sleep(500*time.Millisecond - time.Nanosecond)
		if fires.Load() != 0 {
			t.Fatal("watchdog fired before the minimum interval")
		}
		synctest.Sleep(time.Nanosecond)
		if fires.Load() != 1 {
			t.Fatalf("first tick fired %d times", fires.Load())
		}
		h.StopWatchdog()
		synctest.Sleep(time.Second)
		if fires.Load() != 1 {
			t.Fatal("watchdog fired after stop")
		}
	})
}

func TestHijackableWatchdogSuppressedWhileHijacked(t *testing.T) {
	synctest.Test(t, func(t *testing.T) {
		h := NewHijackable(nil)
		h.SetHijacked(true)
		var fires atomic.Int32
		h.StartWatchdog(WatchdogOptions{
			StuckTimeout:  2 * time.Second,
			CheckInterval: time.Second,
			OnStuck:       func() { fires.Add(1) },
		})
		defer h.StopWatchdog()
		synctest.Sleep(time.Minute)
		if fires.Load() != 0 {
			t.Fatal("watchdog fired while hijacked")
		}
		h.SetHijacked(false)
		synctest.Sleep(time.Second)
		if fires.Load() != 0 {
			t.Fatal("hijacked time counted toward timeout")
		}
		synctest.Sleep(time.Second)
		if fires.Load() != 1 {
			t.Fatal("watchdog did not resume")
		}
	})
}

func TestHijackableWatchdogNotStuckYet(t *testing.T) {
	synctest.Test(t, func(t *testing.T) {
		h := NewHijackable(nil)
		var fires atomic.Int32
		h.StartWatchdog(WatchdogOptions{
			StuckTimeout:  10 * time.Second,
			CheckInterval: time.Second,
			OnStuck:       func() { fires.Add(1) },
		})
		defer h.StopWatchdog()
		synctest.Sleep(9 * time.Second)
		h.NoteProgress()
		synctest.Sleep(10*time.Second - time.Nanosecond)
		if fires.Load() != 0 {
			t.Fatal("progress did not postpone the timeout")
		}
		synctest.Sleep(time.Nanosecond)
		if fires.Load() != 1 {
			t.Fatal("watchdog missed the new deadline")
		}
	})
}

func TestHijackableWatchdogDefaults(t *testing.T) {
	synctest.Test(t, func(t *testing.T) {
		h := NewHijackable(nil)
		var fires atomic.Int32
		h.StartWatchdog(WatchdogOptions{OnStuck: func() { fires.Add(1) }})
		defer h.StopWatchdog()
		synctest.Sleep(time.Second)
		h.NoteProgress()
		// Progress at +1s moves the 120s timeout past the +120s poll.
		synctest.Sleep(124*time.Second - time.Nanosecond)
		if fires.Load() != 0 {
			t.Fatal("default watchdog fired early")
		}
		synctest.Sleep(time.Nanosecond)
		if fires.Load() != 1 {
			t.Fatal("missing default watchdog tick at 125s")
		}
	})
}

func TestHijackableWatchdogCallbackPanicRecovered(t *testing.T) {
	synctest.Test(t, func(t *testing.T) {
		h := NewHijackable(nil)
		var fires atomic.Int32
		h.StartWatchdog(WatchdogOptions{StuckTimeout: time.Second, CheckInterval: time.Second, OnStuck: func() {
			fires.Add(1)
			if fires.Load() == 1 {
				panic("boom")
			}
		}})
		defer h.StopWatchdog()
		synctest.Sleep(2 * time.Second)
		if fires.Load() != 2 {
			t.Fatalf("got %d callbacks, want another tick after panic", fires.Load())
		}
	})
}

func TestHijackableNoteProgress(t *testing.T) {
	h := NewHijackable(nil)
	h.NoteProgress() // just exercises the setter
}
