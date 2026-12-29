//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package graphical_test

import (
	"bytes"
	"encoding/json"
	"errors"
	"os"
	"reflect"
	"testing"
	"time"

	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/graphical"
)

type endpointRow struct {
	Name     string
	Endpoint *string
	Value    []any
	Message  string
}

type corpusStep struct {
	Op       string
	Scope    string
	Fields   json.RawMessage
	TargetID string `json:"target_id"`
	Value    any
	Error    string
	Message  string
}

type targetCorpus struct {
	Rfb         []endpointRow
	Litevirt    []endpointRow
	Definitions []struct {
		Name    string
		Fields  json.RawMessage
		Wire    any
		Message string
	}
	Scenarios []struct {
		Name  string
		Steps []corpusStep
	}
}

// loadCorpus reads graphicaltargets_golden.json, recorded from the reference.
func loadCorpus(t *testing.T) targetCorpus {
	t.Helper()
	raw, err := os.ReadFile("../../provide-uterm-ts/testdata/graphicaltargets_golden.json")
	if err != nil {
		t.Fatal(err)
	}
	var corpus targetCorpus
	if err := json.Unmarshal(raw, &corpus); err != nil {
		t.Fatal(err)
	}
	if len(corpus.Rfb) == 0 || len(corpus.Litevirt) == 0 || len(corpus.Definitions) == 0 || len(corpus.Scenarios) == 0 {
		t.Fatal("a section has no rows")
	}
	return corpus
}

// recordedAt is the instant the corpus was recorded at; its clock moves on a
// second at every reading.
var recordedAt = time.Date(2026, 1, 2, 3, 4, 5, 0, time.UTC)

func corpusDefinition(t *testing.T, fields json.RawMessage) *graphical.Definition {
	t.Helper()
	target := graphical.NewDefinition()
	target.CreatedAt = recordedAt
	if err := json.Unmarshal(fields, target); err != nil {
		t.Fatal(err)
	}
	return target
}

// wireForm is value as decoded JSON, its timestamps in one spelling.
func wireForm(t *testing.T, value any) any {
	t.Helper()
	text, err := json.Marshal(value)
	if err != nil {
		t.Fatal(err)
	}
	var out any
	if err := json.Unmarshal(bytes.ReplaceAll(text, []byte(`+00:00"`), []byte(`Z"`)), &out); err != nil {
		t.Fatal(err)
	}
	return out
}

func messageOf(err error) string {
	if err == nil {
		return ""
	}
	return err.Error()
}

func TestEndpointCorpus(t *testing.T) {
	corpus := loadCorpus(t)
	for _, section := range []struct {
		name  string
		rows  []endpointRow
		parse func(*string) (string, int, error)
	}{
		{"rfb", corpus.Rfb, graphical.ParseRfbEndpoint},
		{"litevirt", corpus.Litevirt, graphical.ParseLitevirtEndpoint},
	} {
		for _, row := range section.rows {
			host, port, err := section.parse(row.Endpoint)
			if messageOf(err) != row.Message {
				t.Errorf("%s, %s: error %q, want %q", section.name, row.Name, messageOf(err), row.Message)
			}
			if row.Message == "" && !reflect.DeepEqual([]any{host, float64(port)}, row.Value) {
				t.Errorf("%s, %s: %s %d, want %v", section.name, row.Name, host, port, row.Value)
			}
		}
	}
}

// A port is read only after the bracket that closes the host.
func TestEndpointPortInsideAnOpenBracket(t *testing.T) {
	endpoint := "]@[v7.a:5"
	if _, _, err := graphical.ParseRfbEndpoint(&endpoint); messageOf(err) != "invalid endpoint port" {
		t.Errorf("%s: %v", endpoint, err)
	}
}

func TestDefinitionCorpus(t *testing.T) {
	for _, row := range loadCorpus(t).Definitions {
		target := corpusDefinition(t, row.Fields)
		if got := messageOf(target.Validate()); got != row.Message {
			t.Errorf("%s: error %q, want %q", row.Name, got, row.Message)
			continue
		}
		if row.Message != "" {
			continue
		}
		if got, want := wireForm(t, target), wireForm(t, row.Wire); !reflect.DeepEqual(got, want) {
			t.Errorf("%s:\n got %v\nwant %v", row.Name, got, want)
		}
		// What was stored reads back as itself.
		stored := *target
		if err := target.Validate(); err != nil || !reflect.DeepEqual(target.Endpoint, stored.Endpoint) {
			t.Errorf("%s: validated again: %v", row.Name, err)
		}
	}
}

type corpusRegistry interface {
	graphical.Registry
	SetClock(func() time.Time)
	Close()
}

func runStep(t *testing.T, registry corpusRegistry, step corpusStep) (any, error) {
	t.Helper()
	var scope graphical.Scope // "broken": neither the system nor a tenant
	switch step.Scope {
	case "broken":
	case "system":
		scope = graphical.SystemScope()
	default:
		scope, _ = graphical.ScopeForTenant(step.Scope)
	}
	switch step.Op {
	case "create":
		return registry.Create(scope, corpusDefinition(t, step.Fields))
	case "update":
		return registry.Update(scope, corpusDefinition(t, step.Fields))
	case "get":
		return registry.Get(scope, step.TargetID)
	case "list":
		return registry.List(scope)
	case "delete":
		return nil, registry.Delete(scope, step.TargetID)
	case "add_static":
		return nil, registry.AddStatic(corpusDefinition(t, step.Fields))
	case "close":
		registry.Close()
		return nil, nil
	}
	t.Fatalf("unknown step %q", step.Op)
	return nil, nil
}

func TestScenarioCorpus(t *testing.T) {
	for _, row := range loadCorpus(t).Scenarios {
		for name, registry := range map[string]corpusRegistry{
			"in memory":     graphical.NewInMemoryRegistry(),
			"control plane": newRegistry(t, "memory"),
		} {
			clock := recordedAt
			registry.SetClock(func() time.Time {
				clock = clock.Add(time.Second)
				return clock
			})
			for i, step := range row.Steps {
				value, err := runStep(t, registry, step)
				if messageOf(err) != step.Message {
					t.Errorf("%s, %s, step %d (%s): error %q, want %q", name, row.Name, i, step.Op, messageOf(err), step.Message)
				}
				if err != nil {
					continue
				}
				if got, want := wireForm(t, value), wireForm(t, step.Value); !reflect.DeepEqual(got, want) {
					t.Errorf("%s, %s, step %d (%s):\n got %v\nwant %v", name, row.Name, i, step.Op, got, want)
				}
			}
		}
	}
}

// TestStaticTargetsCorpus: a target another tenant was seeded with is no
// different from one that does not exist, whatever is tried on it.
func TestStaticTargetsCorpus(t *testing.T) {
	raw, err := os.ReadFile("../../provide-uterm-ts/testdata/security_identity_golden.json")
	if err != nil {
		t.Fatal(err)
	}
	var corpus struct {
		Rows []struct {
			Call, Tenant string
			TargetID     string `json:"target_id"`
			Error        struct {
				Code    int
				Message string
			}
		} `json:"graphical_static_targets"`
	}
	if err := json.Unmarshal(raw, &corpus); err != nil {
		t.Fatal(err)
	}
	if len(corpus.Rows) != 6 {
		t.Fatalf("%d rows", len(corpus.Rows))
	}
	for _, row := range corpus.Rows {
		for name, registry := range map[string]corpusRegistry{
			"in memory":     graphical.NewInMemoryRegistry(),
			"control plane": newRegistry(t, "memory"),
		} {
			for _, tenant := range []string{"acme", "globex"} {
				if err := registry.AddStatic(def(tenant+"-seed", tenant)); err != nil {
					t.Fatal(err)
				}
			}
			scope, _ := graphical.ScopeForTenant(row.Tenant)
			var err error
			if row.Call == "update" {
				_, err = registry.Update(scope, def(row.TargetID, row.Tenant))
			} else {
				err = registry.Delete(scope, row.TargetID)
			}
			var refused *graphical.Error
			// The reference's codes count from one.
			if !errors.As(err, &refused) || int(refused.Code)+1 != row.Error.Code || refused.Message != row.Error.Message {
				t.Errorf("%s, %s %s: %v, want %v", name, row.Call, row.TargetID, err, row.Error)
			}
		}
	}
}
