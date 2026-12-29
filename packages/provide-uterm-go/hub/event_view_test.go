//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package hub

import (
	"context"
	"errors"
	"reflect"
	"strings"
	"testing"
)

// The corpus of what each role reads is replayed through the routes
// (server/event_readers_corpus_test.go). Here: what no route can show.

func contentEvents() []map[string]any {
	return []map[string]any{
		{"type": "annotation", "data": map[string]any{"password": "a secret", "n": 2}},
		{"type": "snapshot", "seq": 4, "data": map[string]any{"screen": "a secret"}},
		{"type": "worker_status", "data": map[string]any{"status": "a secret"}},
	}
}

func TestEventsAreRedactedByTheOutputPolicyAlone(t *testing.T) {
	h, _ := newTestHub(t, func(c *TermHubConfig) {
		c.OutputPolicyGate = staticOutputGate{rules: []RedactionRule{{Pattern: "secret", Replacement: "[hidden]"}}}
	})
	want := []map[string]any{
		// By its text, not by the name of its field: that was the ring's own rule.
		{"type": "annotation", "data": map[string]any{"password": "a [hidden]", "n": 2}},
		{"type": "snapshot", "seq": 4, "data": map[string]any{"screen": "a [hidden]"}},
		{"type": "worker_status", "data": map[string]any{"status": "a secret"}},
	}
	events := contentEvents()
	got, err := h.Router.RedactEventsForRecipient(bg(), "w1", events, newBrowserWS("r"))
	if err != nil || !reflect.DeepEqual(got, want) {
		t.Fatalf("got %v, %v", got, err)
	}
	if !reflect.DeepEqual(events, contentEvents()) {
		t.Fatalf("the stored events changed: %v", events)
	}
}

func TestEventsPassUnchangedWithoutAPolicyToApply(t *testing.T) {
	for name, opt := range map[string]func(*TermHubConfig){
		"no gate":  func(*TermHubConfig) {},
		"no rules": func(c *TermHubConfig) { c.OutputPolicyGate = staticOutputGate{} },
	} {
		h, _ := newTestHub(t, opt)
		got, err := h.Router.RedactEventsForRecipient(bg(), "w1", contentEvents(), newBrowserWS("r"))
		if err != nil || !reflect.DeepEqual(got, contentEvents()) {
			t.Errorf("%s: got %v, %v", name, got, err)
		}
	}
	h, _ := newTestHub(t, nil)
	if view, err := h.Router.EventView(bg(), "w1", newBrowserWS("r"), strp("x")); err != nil || view != nil {
		t.Errorf("a view without a gate: %v, %v", view, err)
	}
}

func TestEventsAreWithheldWhenThePolicyCannotAnswer(t *testing.T) {
	down := func(c *TermHubConfig) { c.OutputPolicyGate = staticOutputGate{err: errors.New("down")} }
	nobody := func(c *TermHubConfig) { down(c); c.IdentityProvider = errIdentityProvider{} }
	for name, opt := range map[string]func(*TermHubConfig){"gate": down, "context": nobody} {
		h, _ := newTestHub(t, opt)
		if got, err := h.Router.RedactEventsForRecipient(bg(), "w1", contentEvents(), newBrowserWS("r")); err == nil || got != nil {
			t.Errorf("%s: got %v, %v", name, got, err)
		}
	}
	h, _ := newTestHub(t, nobody)
	if view, err := h.Router.EventView(bg(), "w1", newBrowserWS("r"), nil); err == nil || view != nil {
		t.Errorf("view: got %v, %v", view, err)
	}
	h, _ = newTestHub(t, down)
	if view, err := h.Router.EventView(bg(), "w1", newBrowserWS("r"), strp("(")); err == nil || view != nil {
		t.Errorf("view with a broken pattern: got %v, %v", view, err)
	}
}

// changingGate counts what it is asked and answers with the rules it has now.
type changingGate struct {
	rules []RedactionRule
	err   error
	asked int
}

func (g *changingGate) GetRedactionRules(context.Context, PolicyContext) ([]RedactionRule, error) {
	g.asked++
	return g.rules, g.err
}

// A view asks for the rules with every event that has content, so that a policy
// that changes applies to a reader that is already there; and shows nothing
// once the policy cannot be asked.
func TestAViewFollowsItsPolicy(t *testing.T) {
	gate := &changingGate{}
	h, _ := newTestHub(t, func(c *TermHubConfig) { c.OutputPolicyGate = gate })
	view, err := h.Router.EventView(bg(), "w1", newBrowserWS("r"), nil)
	if err != nil {
		t.Fatal(err)
	}
	term := map[string]any{"type": "term", "worker_id": "w1", "data": map[string]any{"data": "a secret"}}
	if got, err := view.Show(bg(), term); err != nil || !reflect.DeepEqual(got, term) {
		t.Errorf("no rules: %v, %v", got, err)
	}
	gate.rules = []RedactionRule{{Pattern: "secret", Replacement: "[hidden]"}}
	want := map[string]any{"type": "term", "worker_id": "w1", "data": map[string]any{"data": "a [hidden]"}}
	if got, err := view.Show(bg(), term); err != nil || !reflect.DeepEqual(got, want) {
		t.Errorf("rules: %v, %v", got, err)
	}
	gate.err = errors.New("down")
	if got, err := view.Show(bg(), term); err == nil || got != nil {
		t.Errorf("down: %v, %v", got, err)
	}
	status := map[string]any{"type": "worker_status", "data": map[string]any{}}
	if got, err := view.Show(bg(), status); err != nil || !reflect.DeepEqual(got, status) || gate.asked != 3 {
		t.Errorf("an event with no content: %v, %v, asked %d", got, err, gate.asked)
	}
}

// Only so much of a screen is matched, counted in characters.
func TestThePatternSeesTheFirstCharactersOnly(t *testing.T) {
	gate := &changingGate{}
	h, _ := newTestHub(t, func(c *TermHubConfig) { c.OutputPolicyGate = gate })
	view, err := h.Router.EventView(bg(), "w1", newBrowserWS("r"), strp("X"))
	if err != nil {
		t.Fatal(err)
	}
	for _, row := range []struct {
		before int
		shown  bool
	}{{defaultMaxMatchInputChars - 1, true}, {defaultMaxMatchInputChars, false}} {
		event := map[string]any{"type": "snapshot", "data": map[string]any{"screen": strings.Repeat("é", row.before) + "X"}}
		if got, err := view.Show(bg(), event); err != nil || (got != nil) != row.shown {
			t.Errorf("after %d: shown %v, %v", row.before, got != nil, err)
		}
	}
}
