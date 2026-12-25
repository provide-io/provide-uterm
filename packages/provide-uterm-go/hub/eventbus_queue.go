//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package hub

import (
	"encoding/json"
	"io"
	"maps"
	"unicode/utf8"
)

// queuedEvent is an event that a subscriber has not taken yet; a nil event is
// the worker-disconnected sentinel.
type queuedEvent struct {
	event map[string]any
	bytes int
}

// Ready has a value while there is something to take. It is for one reader:
// each value read calls for one [Subscription.Take].
func (s *Subscription) Ready() <-chan struct{} { return s.ready }

// Take removes the oldest event; nil means that the worker is gone and that
// nothing follows.
func (s *Subscription) Take() map[string]any {
	s.mu.Lock()
	defer s.mu.Unlock()
	event := s.removeOldest()
	if len(s.queue) > 0 {
		s.signal()
	}
	return event
}

// removeOldest needs s.mu and a queue that is not empty.
func (s *Subscription) removeOldest() map[string]any {
	oldest := s.queue[0]
	s.queue[0] = queuedEvent{} // or the array would keep it alive
	s.queue = s.queue[1:]
	s.queuedBytes -= oldest.bytes
	return oldest.event
}

// signal needs s.mu.
func (s *Subscription) signal() {
	select {
	case s.ready <- struct{}{}:
	default:
	}
}

// put appends item, for which the oldest make room in number and in bytes, and
// returns how many did. After the sentinel nothing is taken in any more.
func (s *Subscription) put(item queuedEvent, maxDepth, maxBytes int) (dropped int) {
	s.mu.Lock()
	defer s.mu.Unlock()
	if s.ended {
		return 0
	}
	s.ended = item.event == nil
	for len(s.queue) >= maxDepth || s.queuedBytes+item.bytes > maxBytes {
		s.removeOldest()
		dropped++
	}
	s.queue = append(s.queue, item)
	s.queuedBytes += item.bytes
	s.signal()
	return dropped
}

// byteCount counts what is written to it.
type byteCount int

func (c *byteCount) Write(p []byte) (int, error) {
	*c += byteCount(len(p))
	return len(p), nil
}

// jsonBytes is the size of item as compact JSON. Port of _serialized_bytes.
func jsonBytes(item map[string]any) (int, bool) {
	var size byteCount
	encoder := json.NewEncoder(io.Writer(&size))
	encoder.SetEscapeHTML(false)
	err := encoder.Encode(item)
	return int(size) - len("\n"), err == nil
}

// textField is where an event of that type has its text.
func textField(eventType any) string {
	switch eventType {
	case "term":
		return "data"
	case "snapshot":
		return "screen"
	}
	return "formatted"
}

// fitEvent is item and its size when that is at most maxBytes, else a copy with
// as much of the end of its text as fits. False when that does not help. Port
// of _fit_item_to_bytes.
func fitEvent(item map[string]any, maxBytes int) (map[string]any, int, bool) {
	size, ok := jsonBytes(item)
	if ok && size <= maxBytes {
		return item, size, true
	}
	data, _ := item["data"].(map[string]any)
	field := textField(item["type"])
	text, ok := data[field].(string)
	if !ok {
		return nil, 0, false
	}
	data = maps.Clone(data)
	if _, there := data["raw_tail"]; there && field == "screen" {
		data["raw_tail"] = ""
	}
	data[field] = ""
	item = maps.Clone(item)
	item["data"] = data
	size, ok = jsonBytes(item)
	if !ok || size > maxBytes {
		return nil, 0, false
	}
	kept := newestThatFits(text, maxBytes-size)
	data[field] = kept
	return item, size + jsonTextBytes(kept), true
}

// jsonTextBytes is what text adds to a JSON string that has it.
func jsonTextBytes(text string) (size int) {
	for _, r := range text {
		size += jsonRuneBytes(r)
	}
	return size
}

// newestThatFits is the longest end of text, in whole characters, that takes at
// most maxBytes in a JSON string.
func newestThatFits(text string, maxBytes int) string {
	start := len(text)
	for start > 0 {
		r, width := utf8.DecodeLastRuneInString(text[:start])
		maxBytes -= jsonRuneBytes(r)
		if maxBytes < 0 {
			break
		}
		start -= width
	}
	return text[start:]
}

func jsonRuneBytes(r rune) int {
	switch {
	case r == '"', r == '\\', r == '\n', r == '\r', r == '\t', r == '\b', r == '\f':
		return len(`\n`)
	case r < ' ':
		return len(`\u0000`)
	}
	return utf8.RuneLen(r)
}
