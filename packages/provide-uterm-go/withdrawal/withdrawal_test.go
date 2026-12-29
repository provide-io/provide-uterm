//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package withdrawal

import "testing"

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
	select {
	case <-visit.Over():
		t.Error("it is over")
	default:
	}
	if end := visit.End(); end == nil || end.Reason != "first" || end.Code != 4403 || end.Status != 403 {
		t.Errorf("%+v", end)
	}
	if told != 0 {
		t.Error("an end is not yet over")
	}
	visit.Close()
	visit.Close()
	<-visit.Over()
	visit.WhenOver(func() { told += 10 })
	if told != 11 {
		t.Errorf("told %d", told)
	}
}
