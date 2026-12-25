//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package hub

import (
	"encoding/json"
	"strings"
	"testing"
)

// queuedOf is what sub has not taken yet, and its size as compact JSON.
func queuedOf(t *testing.T, sub *Subscription) (events []map[string]any, size int) {
	t.Helper()
	for sub.Pending() > 0 {
		event := recv(sub)
		raw, err := json.Marshal(event)
		if err != nil {
			t.Fatal(err)
		}
		events, size = append(events, event), size+len(raw)
	}
	return events, size
}

func TestASubscriptionHoldsAMebibyte(t *testing.T) {
	b := NewEventBus(EventBusOptions{})
	sub, remove := mustWatch(t, b, "w1", nil, nil)
	defer remove()
	for seq := range 20 {
		b.Enqueue("w1", evt(seq, "term", map[string]any{"data": strings.Repeat("x", 100_000)}))
	}
	mustEqual(t, sub.Dropped(), 10, "a megabyte is ten of them")
	events, size := queuedOf(t, sub)
	mustEqual(t, events[0]["seq"].(int), 10, "the oldest go")
	mustEqual(t, len(events), 10, "ten stay")
	mustTrue(t, size <= 1<<20, "within the limit")
	// What was taken makes room.
	b.Enqueue("w1", evt(20, "term", map[string]any{"data": strings.Repeat("x", 1_000_000)}))
	mustEqual(t, sub.Dropped(), 10, "nothing more is dropped")
}

func TestABudgetIsUsedToTheLastByte(t *testing.T) {
	event := evt(1, "term", map[string]any{"data": "ab"})
	const size = len(`{"worker_id":"w1","seq":1,"ts":1,"type":"term","data":{"data":"ab"}}`)
	b := NewEventBus(EventBusOptions{MaxQueueBytes: 2 * size})
	sub, _ := mustWatch(t, b, "w1", nil, nil)
	b.Enqueue("w1", event)
	b.Enqueue("w1", event)
	mustEqual(t, sub.Dropped(), 0, "two fit exactly")
	b.Enqueue("w1", event)
	mustEqual(t, sub.Dropped(), 1, "a third takes the place of the first")
	mustEqual(t, sub.Pending(), 2, "two are held")
}

// An event larger than the whole budget keeps the end of its text, in whole
// letters.
func TestAnEventTooLargeKeepsItsNewestText(t *testing.T) {
	const budget = 256
	long := strings.Repeat("\u00e9\n\x01\"\u2028", 400)
	for kind, field := range map[string]string{"term": "data", "snapshot": "screen", "analysis": "formatted"} {
		b := NewEventBus(EventBusOptions{MaxQueueBytes: budget})
		sub, _ := mustWatch(t, b, "w1", nil, nil)
		other, _ := mustWatch(t, b, "w1", nil, nil)
		data := map[string]any{field: long + "NEWEST", "raw_tail": "tail"}
		b.Enqueue("w1", evt(1, kind, data))
		got := recv(sub)["data"].(map[string]any)
		text := got[field].(string)
		mustTrue(t, strings.HasSuffix(long+"NEWEST", text) && strings.HasSuffix(text, "NEWEST"), kind+": the end stays")
		mustTrue(t, len(text) > budget/4, kind+": as much as fits")
		tail := "tail"
		if kind == "snapshot" {
			tail = "" // the screen has it
		}
		mustEqual(t, got["raw_tail"].(string), tail, kind+": raw_tail")
		mustEqual(t, recv(other)["data"].(map[string]any)[field].(string), text, kind+": the same for everybody")
		mustEqual(t, data[field].(string), long+"NEWEST", kind+": the event itself is left alone")
	}
}

// The text is cut where one letter more would be too much, however it is
// spelled in JSON.
func TestTheNewestTextThatFits(t *testing.T) {
	for text, want := range map[string]string{
		"abcdef": "cdef", "\u00e9\u00e9\u00e9": "\u00e9\u00e9", "a\u00e9bcd": "bcd",
		"ab\n\"": "\n\"", "a\x01": "", "\x01abc": "abc", "ab\\\\": "\\\\", "\u2028b": "\u2028b", "": "",
	} {
		mustEqual(t, newestThatFits(text, 4), want, text)
	}
	mustEqual(t, newestThatFits("a\x01", 7), "a\x01", "a control character is six bytes")
}

func TestAnEventThatCannotBeMadeToFitIsDropped(t *testing.T) {
	const budget = 80
	for name, event := range map[string]map[string]any{
		"no data":        {"type": "term", "data": strings.Repeat("x", budget)},
		"no text":        {"type": "snapshot", "data": map[string]any{"screen": make([]int, budget)}},
		"too much else":  {"type": "term", "data": map[string]any{"data": "x", "more": strings.Repeat("x", budget)}},
		"no JSON either": {"type": "term", "data": map[string]any{"data": make(chan int)}},
	} {
		var drops int
		b := NewEventBus(EventBusOptions{MaxQueueBytes: budget, OnMetric: func(_ string, n int) { drops += n }})
		sub, _ := mustWatch(t, b, "w1", nil, nil)
		b.Enqueue("w1", evt(1, "x", nil))
		b.Enqueue("w1", event)
		mustEqual(t, sub.Dropped(), 1, name+": counted")
		mustEqual(t, drops, 1, name+": in the metric")
		events, _ := queuedOf(t, sub)
		mustEqual(t, len(events), 1, name+": what was there stays")
	}
}

// Nothing comes after the end, though a producer was about to deliver when the
// worker went.
func TestNothingFollowsTheEnd(t *testing.T) {
	b := NewEventBus(EventBusOptions{})
	sub, _ := mustWatch(t, b, "w1", nil, nil)
	b.CloseWorker("w1")
	b.deliver(sub, map[string]any{"type": "late"}, 1)
	mustTrue(t, recv(sub) == nil, "the end")
	mustEqual(t, sub.Pending(), 0, "and nothing else")
	select {
	case <-sub.Ready():
		t.Error("ready with nothing to take")
	default:
	}
}
