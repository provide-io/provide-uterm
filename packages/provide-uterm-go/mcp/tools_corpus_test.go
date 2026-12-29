//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package mcp

import (
	"encoding/json"
	"os"
	"reflect"
	"regexp"
	"slices"
	"strings"
	"testing"

	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/client"
)

// mcpCorpus decodes one corpus recorded from the reference beside the
// TypeScript port.
func mcpCorpus(t *testing.T, name string, into any) {
	t.Helper()
	raw, err := os.ReadFile("../../provide-uterm-ts/testdata/" + name + "_golden.json")
	if err != nil {
		t.Fatal(err)
	}
	if err := json.Unmarshal(raw, into); err != nil {
		t.Fatal(err)
	}
}

// plain is a value as JSON would carry it: numbers are float64.
func plain(t *testing.T, value any) any {
	t.Helper()
	text, err := json.Marshal(value)
	if err != nil {
		t.Fatal(err)
	}
	var out any
	_ = json.Unmarshal(text, &out)
	return out
}

var (
	capitalAfterSmall = regexp.MustCompile(`([a-z])([A-Z])`)
	invalidPattern    = regexp.MustCompile(`^invalid pattern: .*`)
)

func snake(name string) string {
	return strings.ToLower(capitalAfterSmall.ReplaceAllString(name, "${1}_$2"))
}

// referenceCall spells a recorded client call as the reference's client has it:
// what was not given is dropped from both, since here it is "" and there None.
func referenceCall(call recordedCall) map[string]any {
	method := call.Method
	if action, ok := strings.CutPrefix(method, "GUI"); ok {
		method = "gui" + action
	}
	out := map[string]any{"method": snake(method)}
	for key, value := range call.Params {
		if config, ok := value.(map[string]any); ok && call.Method == "QuickConnect" {
			for k, v := range config {
				out[k] = v
			}
			continue
		}
		out[snake(key)] = value
	}
	return out
}

func withoutAbsent(call map[string]any) map[string]any {
	out := map[string]any{}
	for key, value := range call {
		if value != nil && value != "" {
			out[key] = value
		}
	}
	return out
}

// sameRejection makes the engine's own words for a malformed pattern, which
// differ between RE2 and re, compare equal.
func sameRejection(result any) any {
	if m, ok := result.(map[string]any); ok {
		if detail, ok := m["detail"].(string); ok {
			m["detail"] = invalidPattern.ReplaceAllString(detail, "invalid pattern: ...")
		}
	}
	return result
}

// TestToolCorpus replays every recorded tool call: what it asks of the server
// and what it makes of the answer.
func TestToolCorpus(t *testing.T) {
	for _, name := range []string{"mcpsessiontools", "mcphijacktools"} {
		var corpus struct {
			Cases []struct {
				Name, Tool   string
				Args, Result map[string]any
				OK           bool
				Data         any
				Calls        []map[string]any
			}
		}
		mcpCorpus(t, name, &corpus)
		if len(corpus.Cases) == 0 {
			t.Fatalf("%s: no cases", name)
		}
		for _, c := range corpus.Cases {
			if _, object := c.Data.(map[string]any); !object && c.Tool == "server_health" {
				continue // this port's client hands on nothing but an object from there
			}
			f := &fakeClient{anyResp: c.Data}
			f.objResp, _ = c.Data.(map[string]any)
			if !c.OK {
				f.objErr = &client.APIError{Body: c.Data}
				f.anyErr = f.objErr
			}
			tools := slices.Concat(hijackTools(f, adminAuth()), sessionTools(f, adminAuth()), guiTools(f, adminAuth()))
			got := sameRejection(plain(t, invoke(t, findTool(t, tools, c.Tool), c.Args)))
			if want := sameRejection(plain(t, c.Result)); !reflect.DeepEqual(got, want) {
				t.Errorf("%s / %s:\n  go:     %v\n  python: %v", name, c.Name, got, want)
			}
			if len(f.calls) != len(c.Calls) {
				t.Errorf("%s / %s: asked %v, Python %v", name, c.Name, f.calls, c.Calls)
				continue
			}
			for i, call := range f.calls {
				asked := withoutAbsent(plain(t, referenceCall(call)).(map[string]any))
				if want := withoutAbsent(c.Calls[i]); !reflect.DeepEqual(asked, want) {
					t.Errorf("%s / %s:\n  go asks:     %v\n  python asks: %v", name, c.Name, asked, want)
				}
			}
		}
	}
}

// TestPatternCorpus replays every pattern the reference judges.
func TestPatternCorpus(t *testing.T) {
	type row struct {
		Name      string
		Pattern   *string
		Refused   bool
		Rejection map[string]any
		Error     string
	}
	var guards struct {
		Cap          int   `json:"max_pattern_length"`
		Catastrophic []row `json:"catastrophic"`
		Compiled     []row `json:"compiled"`
		Rejections   []row `json:"pattern_rejections"`
		Either       []row `json:"compiled_or_rejection"`
	}
	var policy struct {
		Cap        int   `json:"max_user_pattern_len"`
		Keystrokes int   `json:"max_keystroke_bytes"`
		Patterns   []row `json:"patterns"`
	}
	mcpCorpus(t, "mcpguards", &guards)
	mcpCorpus(t, "mcppolicy", &policy)
	if guards.Cap != MaxUserPatternLen || policy.Cap != MaxUserPatternLen || policy.Keystrokes != MaxKeystrokeBytes {
		t.Errorf("caps %d and %d, Python %d and %d", MaxUserPatternLen, MaxKeystrokeBytes, policy.Cap, policy.Keystrokes)
	}
	if len(guards.Catastrophic) == 0 || len(guards.Compiled) == 0 || len(guards.Rejections) == 0 || len(guards.Either) == 0 || len(policy.Patterns) == 0 {
		t.Fatal("empty corpus")
	}
	for _, r := range guards.Catastrophic {
		if got := hasCatastrophicConstruct(*r.Pattern); got != r.Refused {
			t.Errorf("%s: refused = %v", r.Name, got)
		}
	}
	for _, r := range guards.Compiled {
		_, err := compileUserPattern(*r.Pattern)
		got := ""
		if err != nil {
			got = invalidPattern.ReplaceAllString(err.Error(), "invalid pattern: ...")
		}
		if want := invalidPattern.ReplaceAllString(r.Error, "invalid pattern: ..."); got != want {
			t.Errorf("%s: %q, want %q", r.Name, got, want)
		}
	}
	for _, r := range slices.Concat(guards.Rejections, guards.Either, policy.Patterns) {
		want := sameRejection(plain(t, r.Rejection))
		if got := sameRejection(plain(t, rejectBadPattern(r.Pattern))); !reflect.DeepEqual(got, want) {
			t.Errorf("%s: %v, want %v", r.Name, got, want)
		}
		compiled, rejection := compiledPatternOrRejection(r.Pattern)
		if got := sameRejection(plain(t, rejection)); !reflect.DeepEqual(got, want) || (compiled != nil) != (r.Pattern != nil && r.Rejection == nil) {
			t.Errorf("%s: %v, %v, want %v", r.Name, compiled, got, want)
		}
	}
}
