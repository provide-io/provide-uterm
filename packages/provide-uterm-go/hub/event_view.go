//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package hub

import (
	"context"
	"regexp"
)

// EventView is what one reader may see of a worker's events as they happen:
// each redacted by the output policy of the reader's role, then matched against
// the reader's own pattern. Matching what the bus holds instead would tell the
// reader what its copy hides. Port of event_view.EventView.
type EventView struct {
	gate     OutputPolicyGate
	context  PolicyContext
	pattern  *regexp.Regexp // nil = every event
	maxChars int
}

// Show returns event as the reader may see it, or nil when it does not match
// the reader's pattern. The rules are asked for per event, so a policy that
// changes applies to a reader that is already there; an error means that what
// must be hidden is not known, and nothing may be shown.
func (v *EventView) Show(ctx context.Context, event map[string]any) (map[string]any, error) {
	if redactedEventTypes[str(event["type"])] {
		rules, err := v.gate.GetRedactionRules(ctx, v.context)
		if err != nil {
			return nil, err
		}
		if len(rules) > 0 {
			event = redactEvent(event, NewStreamRedactor(rules))
		}
	}
	if v.pattern != nil && !screenMatches(event, v.pattern, v.maxChars) {
		return nil, nil
	}
	return event, nil
}

// redactEvent returns event with its content redacted, as the frame it records
// would be. An annotation has no fixed content field, so every string in it is.
// Port of redact_event.
func redactEvent(event map[string]any, r *StreamRedactor) map[string]any {
	kind := str(event["type"])
	if !redactedEventTypes[kind] {
		return event
	}
	data, _ := event["data"].(map[string]any)
	out := copyMap(event)
	if kind == "annotation" {
		out["data"] = redactValue(data, r, false)
		return out
	}
	frame := copyMap(data)
	frame["type"] = kind
	redacted := redactFrameFields(frame, r)
	kept := make(map[string]any, len(data))
	for name := range data {
		kept[name] = redacted[name]
	}
	out["data"] = kept
	return out
}

// screenMatches reports whether pattern occurs in the screen event carries; one
// without has an empty screen. Port of event_bus.screen_matches.
func screenMatches(event map[string]any, pattern *regexp.Regexp, maxChars int) bool {
	screen := extractScreen(event)
	if len(screen) > maxChars {
		screen = runeSlice(screen, maxChars)
	}
	return pattern.MatchString(screen)
}

// EventView is how recipient may see events as they happen; nil when no policy
// applies. pattern is the reader's filter on the screen, which has to be given
// here, and not to the bus, when a policy applies. Port of event_view.
func (r *MessageRouter) EventView(
	ctx context.Context, workerID string, recipient BrowserConn, pattern *string,
) (*EventView, error) {
	hub := r.hub
	if hub.outputPolicyGate == nil {
		return nil, nil
	}
	compiled, err := compilePattern2(pattern, defaultMaxPatternLength)
	if err != nil {
		return nil, err
	}
	pc, err := hub.preparePolicyContext(ctx, recipient, workerID, strp("output"))
	if err != nil {
		return nil, err
	}
	return &EventView{
		gate: hub.outputPolicyGate, context: pc, pattern: compiled, maxChars: defaultMaxMatchInputChars,
	}, nil
}

// RedactEventsForRecipient returns events as the output policy lets recipient
// read them. The ring holds one copy for every reader, redacted by the server's
// own rules only. The rules are asked for once for all of them; unchanged when
// no gate is configured or it yields no rules. Port of
// redact_events_for_recipient.
func (r *MessageRouter) RedactEventsForRecipient(
	ctx context.Context, workerID string, events []map[string]any, recipient BrowserConn,
) ([]map[string]any, error) {
	hub := r.hub
	if hub.outputPolicyGate == nil {
		return events, nil
	}
	pc, err := hub.preparePolicyContext(ctx, recipient, workerID, strp("output"))
	if err != nil {
		return nil, err
	}
	rules, err := hub.outputPolicyGate.GetRedactionRules(ctx, pc)
	if err != nil {
		return nil, err
	}
	if len(rules) == 0 {
		return events, nil
	}
	redactor := NewStreamRedactor(rules)
	out := make([]map[string]any, len(events))
	for i, event := range events {
		out[i] = redactEvent(event, redactor)
	}
	return out, nil
}
