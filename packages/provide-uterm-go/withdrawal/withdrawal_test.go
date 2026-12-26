//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package withdrawal

import (
	"testing"
	"time"
)

func TestPatience(t *testing.T) {
	var patience Patience
	start := time.Unix(1000, 0)
	for range 2 {
		now, waited := start, []time.Duration{}
		for {
			pause, ok := patience.Pause(now)
			if !ok {
				break
			}
			waited, now = append(waited, pause), now.Add(pause)
		}
		// 1, 2, 4 … 32 are 63 seconds; three whole minutes; and what is left of five.
		if len(waited) != 10 || waited[0] != FirstRetry || waited[5] != 32*time.Second || waited[8] != RecheckEvery ||
			waited[9] != 57*time.Second || now != start.Add(GiveUpAfter) {
			t.Errorf("it waited %v", waited)
		}
		patience.Answered()
	}
}

func TestVisit(t *testing.T) {
	var visit Visit
	told := 0
	visit.WhenOver(func() { told++ })
	if visit.End() != nil {
		t.Fatal("it has ended")
	}
	if !visit.Finish(Changed("first")) || visit.Finish(Changed("second")) {
		t.Error("it ends once")
	}
	<-visit.Ended()
	if end := visit.End(); end == nil || end.Reason != "first" || end.Code != 4403 || end.Status != 403 {
		t.Errorf("%+v", end)
	}
	if told != 0 {
		t.Error("an end is not yet over")
	}
	visit.Close()
	visit.Close()
	visit.WhenOver(func() { told += 10 })
	if told != 11 {
		t.Errorf("told %d", told)
	}
}
