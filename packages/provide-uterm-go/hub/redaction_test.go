//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package hub

import (
	"encoding/json"
	"errors"
	"math"
	"os"
	"slices"
	"strings"
	"testing"
	"time"

	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/redaction"
)

// --- StreamRedactor engine ------------------------------------------------

func TestStreamRedactorEmptyRulesIdentity(t *testing.T) {
	r := NewStreamRedactor(nil)
	mustEqual(t, r.Redact("anything AKIAIOSFODNN7EXAMPLE"), "anything AKIAIOSFODNN7EXAMPLE", "no rules -> identity") // pragma: allowlist secret
}

func TestStreamRedactorAllInvalidRulesIdentity(t *testing.T) {
	// Lookbehind, and a lookahead with pattern after it: neither is a tail
	// lookahead, so RE2 cannot express either -> all skipped -> identity.
	r := NewStreamRedactor([]RedactionRule{
		{Pattern: `foo(?=bar)baz`, Replacement: "X"},
		{Pattern: `(?<=a)b`, Replacement: "Y"},
	})
	if r.pattern != nil {
		t.Fatal("all-invalid rule set should leave pattern nil (identity)")
	}
	mustEqual(t, r.Redact("foobarbaz ab"), "foobarbaz ab", "all invalid -> identity")
}

func TestStreamRedactorSkipsInvalidKeepsValid(t *testing.T) {
	r := NewStreamRedactor([]RedactionRule{
		{Pattern: `(?<=x)bad`, Replacement: "[BAD]"}, // skipped (RE2 rejects lookbehind)
		{Pattern: `secret`, Replacement: "[OK]"},
	})
	mustEqual(t, r.Redact("xbad and secret"), "xbad and [OK]", "invalid skipped, valid applied")
}

// A lookahead at the very end of a rule is honoured, as Python's re honours
// it: the match must be followed by the lookahead's text, which is checked
// but neither replaced nor consumed. Expected values are CPython's re.sub.
func TestStreamRedactorTailLookahead(t *testing.T) {
	cases := []struct{ pattern, in, want string }{
		{`foo(?=bar)`, "foobar foo", "Xbar foo"},
		// A lazy body extends until the lookahead holds.
		{`a.*?(?=;)`, "ab;cd;", "X;cd;"},
		// The lookahead's text is not consumed: the next match may start in it.
		{`x\d(?=x)`, "x1x2x", "XXx"},
		{`k=(\S+?)(?=,|$)`, "k=v1,k=v2", "X,X"},
		// Inside a group, at the end of the pattern, still counts as the tail.
		{`(?i:pw=([^ ]+?)(?=\s|$))`, "PW=a pw=b", "X X"},
		// A rule that is nothing but a lookahead replaces nothing and inserts
		// its replacement, stepping on past each position, as re.sub does.
		{`(?=x)`, "axbx", "aXxbXx"},
		{`(?=$)`, "ab", "abX"},
		// A ")" in a character class does not close the lookahead early.
		{`a[)](?=b)`, "a)b a)c", "Xb a)c"},
	}
	for _, c := range cases {
		r := NewStreamRedactor([]RedactionRule{{Pattern: c.pattern, Replacement: "X"}})
		mustEqual(t, r.Redact(c.in), c.want, c.pattern)
	}
}

// Rules with and without a lookahead, different replacements, so the rule a
// match belongs to is found past the lookahead's group too.
// What is not a tail lookahead is left to RE2, which rejects it or reads it
// as something else.
func TestTailLookaheadRecognition(t *testing.T) {
	for _, p := range []string{`a\(?=b`, `a(?=b`, `a(?=b)c`, `abc`} {
		if _, ok := tailLookahead(p, "n"); ok {
			t.Errorf("tailLookahead(%q) recognised a tail lookahead", p)
		}
	}
	if got, ok := tailLookahead(`(?i:k=(\w+)(?=;))`, "n"); !ok || got != `(?i:k=(\w+)(?P<n>;))` {
		t.Errorf("tailLookahead rewrote to %q, %t", got, ok)
	}
	// Parentheses in a class or escaped inside the lookahead do not close it.
	if got, ok := tailLookahead(`k(?=[)]|\))`, "n"); !ok || got != `k(?P<n>[)]|\))` {
		t.Errorf("tailLookahead rewrote to %q, %t", got, ok)
	}
}

func TestStreamRedactorTailLookaheadAmongRules(t *testing.T) {
	r := NewStreamRedactor([]RedactionRule{
		{Pattern: `tok=(\w+)(?=;)`, Replacement: "[TOK]"},
		{Pattern: `secret`, Replacement: "[S]"},
	})
	mustEqual(t, r.Redact("tok=abc; secret tok=def"), "[TOK]; [S] tok=def", "lookahead rule among others")
}

func TestStreamRedactorSingleReplacementFastPath(t *testing.T) {
	// All rules share one replacement -> single-replacement path. The
	// replacement is literal (no $-expansion of the captured text).
	r := NewStreamRedactor([]RedactionRule{
		{Pattern: `foo`, Replacement: "$1-X"},
		{Pattern: `bar`, Replacement: "$1-X"},
	})
	mustEqual(t, r.Redact("foo bar baz"), "$1-X $1-X baz", "single replacement literal")
}

func TestStreamRedactorMultiReplacementBisect(t *testing.T) {
	// Distinct replacements + a rule that itself has nested groups, so the
	// lastindex->rule bisect must skip over inner group indices.
	r := NewStreamRedactor([]RedactionRule{
		{Pattern: `a(b)(c)`, Replacement: "[ABC]"},
		{Pattern: `xyz`, Replacement: "[XYZ]"},
	})
	mustEqual(t, r.Redact("abc then xyz"), "[ABC] then [XYZ]", "bisect picks correct rule")
}

func TestStreamRedactorDefaultReplacement(t *testing.T) {
	// An empty Replacement defaults to "[REDACTED]" (RedactionRule model default).
	r := NewStreamRedactor([]RedactionRule{{Pattern: `pw`}})
	mustEqual(t, r.Redact("my pw here"), "my [REDACTED] here", "empty replacement default")
}

func TestStreamRedactorNoMatchMultiPath(t *testing.T) {
	r := NewStreamRedactor([]RedactionRule{
		{Pattern: `a`, Replacement: "[A]"},
		{Pattern: `b`, Replacement: "[B]"},
	})
	mustEqual(t, r.Redact("zzz"), "zzz", "multi path no match returns input")
}

// --- redactValue ----------------------------------------------------------

func TestRedactValueNestedAndScalars(t *testing.T) {
	r := NewStreamRedactor([]RedactionRule{{Pattern: `sec`, Replacement: "[R]"}})
	in := map[string]any{
		"s":    "a sec b",
		"n":    42,
		"f":    1.5,
		"b":    true,
		"none": nil,
		"list": []any{"sec", 7, map[string]any{"k": "sec"}},
	}
	out := redactValue(in, r, false).(map[string]any)
	mustEqual(t, out["s"].(string), "a [R] b", "string redacted")
	mustEqual(t, out["n"].(int), 42, "int unchanged")
	mustEqual(t, out["f"].(float64), 1.5, "float unchanged")
	mustEqual(t, out["b"].(bool), true, "bool unchanged")
	if out["none"] != nil {
		t.Fatal("nil unchanged")
	}
	lst := out["list"].([]any)
	mustEqual(t, lst[0].(string), "[R]", "list string redacted")
	mustEqual(t, lst[1].(int), 7, "list int unchanged")
	mustEqual(t, lst[2].(map[string]any)["k"].(string), "[R]", "nested map string redacted")
	// Input not mutated.
	mustEqual(t, in["s"].(string), "a sec b", "input not mutated")
}

func TestRedactValueDepthCap(t *testing.T) {
	r := NewStreamRedactor([]RedactionRule{{Pattern: `sec`, Replacement: "[R]"}})
	nest := func(n int) any {
		var v any = "sec"
		for i := 0; i < n; i++ {
			v = map[string]any{"k": v}
		}
		return v
	}
	innermost := func(v any) any {
		for {
			m, ok := v.(map[string]any)
			if !ok {
				return v
			}
			v = m["k"]
		}
	}
	// The last level inside the cap is walked and redacted...
	mustEqual(t, innermost(redactValue(nest(redaction.RedactMaxDepth), r, false)).(string), "[R]", "inside cap")
	// ...and a container AT the cap is replaced whole, never returned verbatim
	// (it used to be, which shipped any secret nested below the cap).
	mustEqual(t, innermost(redactValue(nest(redaction.RedactMaxDepth+1), r, false)).(string),
		redaction.DepthLimitMarker, "container at cap replaced")
	mustEqual(t, redactValue("sec", r, false).(string), "[R]", "bare string redacted")
}

func TestRedactValueKeyAware(t *testing.T) {
	r := NewStreamRedactor([]RedactionRule{{Pattern: `sec`, Replacement: "[R]"}})
	in := map[string]any{"accessToken": "opaque", "note": "sec"}
	off := redactValue(in, r, false).(map[string]any)
	mustEqual(t, off["accessToken"].(string), "opaque", "key-aware off keeps value")
	on := redactValue(in, r, true).(map[string]any)
	mustEqual(t, on["accessToken"].(string), redaction.SensitiveKeyMarker, "key-aware on masks value")
	mustEqual(t, on["note"].(string), "[R]", "text still redacted")
}

// --- redactFrameFields ----------------------------------------------------

func TestRedactFrameFieldsTerm(t *testing.T) {
	r := NewStreamRedactor([]RedactionRule{{Pattern: `tok`, Replacement: "[T]"}})
	out := redactFrameFields(map[string]any{"type": "term", "data": "a tok b"}, r)
	mustEqual(t, out["data"].(string), "a [T] b", "term data redacted")
}

func TestRedactFrameFieldsSnapshot(t *testing.T) {
	r := NewStreamRedactor([]RedactionRule{{Pattern: `sec`, Replacement: "[R]"}})
	in := map[string]any{
		"type":            "snapshot",
		"screen":          "sec on screen",
		"raw_tail":        "sec tail",
		"ansi_repaint":    "\x1b[31msec",
		"prompt_detected": map[string]any{"prompt_text": "sec prompt", "prompt_id": "p1"},
	}
	out := redactFrameFields(in, r)
	if _, exists := out["ansi_repaint"]; exists || in["ansi_repaint"] == nil {
		t.Fatal("repaint must be removed from the redacted copy only")
	}
	mustEqual(t, out["screen"].(string), "[R] on screen", "screen redacted")
	mustEqual(t, out["raw_tail"].(string), "[R] tail", "raw_tail redacted")
	pd := out["prompt_detected"].(map[string]any)
	mustEqual(t, pd["prompt_text"].(string), "[R] prompt", "prompt text redacted")
	mustEqual(t, pd["prompt_id"].(string), "p1", "prompt id unchanged")
	// Input untouched.
	mustEqual(t, in["screen"].(string), "sec on screen", "input screen not mutated")
}

func TestRedactFrameFieldsSnapshotNonStringRawTail(t *testing.T) {
	r := NewStreamRedactor([]RedactionRule{{Pattern: `sec`, Replacement: "[R]"}})
	// raw_tail absent / non-string is left as-is (no key added), prompt_detected absent.
	out := redactFrameFields(map[string]any{"type": "snapshot", "screen": "sec", "raw_tail": 9}, r)
	mustEqual(t, out["screen"].(string), "[R]", "screen redacted")
	mustEqual(t, out["raw_tail"].(int), 9, "non-string raw_tail unchanged")
}

func TestRedactFrameFieldsAnalysisVariants(t *testing.T) {
	r := NewStreamRedactor([]RedactionRule{{Pattern: `sec`, Replacement: "[R]"}})
	// raw as string.
	o1 := redactFrameFields(map[string]any{"type": "analysis", "formatted": "sec f", "raw": "sec r"}, r)
	mustEqual(t, o1["formatted"].(string), "[R] f", "formatted redacted")
	mustEqual(t, o1["raw"].(string), "[R] r", "string raw redacted")
	// raw as map.
	o2 := redactFrameFields(map[string]any{"type": "analysis", "formatted": "x", "raw": map[string]any{"k": "sec"}}, r)
	mustEqual(t, o2["raw"].(map[string]any)["k"].(string), "[R]", "map raw redacted")
	// raw as list.
	o3 := redactFrameFields(map[string]any{"type": "analysis", "formatted": "x", "raw": []any{"sec"}}, r)
	mustEqual(t, o3["raw"].([]any)[0].(string), "[R]", "list raw redacted")
	// raw as scalar (untouched).
	o4 := redactFrameFields(map[string]any{"type": "analysis", "formatted": "x", "raw": 5}, r)
	mustEqual(t, o4["raw"].(int), 5, "scalar raw unchanged")
}

func TestRedactFrameFieldsOtherTypeUnchanged(t *testing.T) {
	r := NewStreamRedactor([]RedactionRule{{Pattern: `sec`, Replacement: "[R]"}})
	in := map[string]any{"type": "hello", "screen": "sec"}
	out := redactFrameFields(in, r)
	// Same reference returned; not redacted.
	mustEqual(t, out["screen"].(string), "sec", "non-content frame unchanged")
}

func TestRedactFrameFieldsFieldDefaults(t *testing.T) {
	// Absent content field coerces to "" (Python str(msg.get(k,""))).
	r := NewStreamRedactor([]RedactionRule{{Pattern: `sec`, Replacement: "[R]"}})
	out := redactFrameFields(map[string]any{"type": "term"}, r)
	mustEqual(t, out["data"].(string), "", "absent data -> empty")
}

// --- gates ----------------------------------------------------------------

func TestRedactFrameFieldsConcreteRedactor(t *testing.T) {
	rules := []RedactionRule{{Pattern: `AKIA[0-9A-Z]{16}`, Replacement: "[AWS]"}}
	out := redactFrameFields(map[string]any{"type": "term", "data": "id AKIAIOSFODNN7EXAMPLE"}, NewStreamRedactor(rules))
	mustEqual(t, out["data"].(string), "id [AWS]", "concrete redactor applies rules")
}

// A reader without a connection is judged by the roles they come with.
func TestRedactTextForPrincipal(t *testing.T) {
	reader := &Principal{SubjectID: "bob", Roles: map[string]bool{"operator": true}}
	for name, tc := range map[string]struct {
		gate OutputPolicyGate
		want string
	}{
		"no policy":   {nil, "a secret"},
		"a rule":      {roleRules{rules: map[string][]RedactionRule{"operator": {{Pattern: "secret", Replacement: "-"}}}}, "a -"},
		"no answer":   {roleRules{err: errors.New("gone")}, ""},
		"no rule":     {roleRules{}, "a secret"},
		"others' one": {roleRules{rules: map[string][]RedactionRule{"viewer": {{Pattern: "secret"}}}}, "a secret"},
	} {
		h, _ := newTestHub(t, func(c *TermHubConfig) { c.OutputPolicyGate = tc.gate })
		got, err := h.RedactTextForPrincipal(bg(), "w1", "a secret", reader)
		if got != tc.want || (err != nil) != (name == "no answer") {
			t.Errorf("%s: %q, %v", name, got, err)
		}
	}
}

func TestOutputPolicyGates(t *testing.T) {
	noop := NoOpOutputPolicyGate{}
	rules, err := noop.GetRedactionRules(bg(), PolicyContext{})
	mustEqual(t, err, nil, "noop no err")
	if len(rules) != 0 {
		t.Fatal("noop gate yields no rules")
	}
	def := DefaultRulesOutputPolicyGate{}
	dr, err := def.GetRedactionRules(bg(), PolicyContext{})
	mustEqual(t, err, nil, "default gate no err")
	mustEqual(t, len(dr), len(DefaultRules()), "default gate yields default rules")
}

// --- end-to-end through the hub seam --------------------------------------

func TestBroadcastRedactsRealSecretViaDefaultRules(t *testing.T) {
	h, _ := newTestHub(t, func(c *TermHubConfig) {
		c.OutputPolicyGate = DefaultRulesOutputPolicyGate{}
	})
	a := newBrowserWS("a")
	st := NewWorkerTermState()
	st.Browsers[a] = "viewer"
	h.registry.Put("w1", st)

	err := h.Broadcast(bg(), "w1", map[string]any{
		"type":   "snapshot",
		"screen": "leak AKIAIOSFODNN7EXAMPLE end", // pragma: allowlist secret
	})
	mustEqual(t, err, nil, "broadcast err")
	frame := decodeOneControl(t, a.last())
	mustEqual(t, frame["screen"].(string), "leak [AWS_ACCESS_KEY_REDACTED] end", "AWS key redacted per recipient")
}

func TestGetLastSnapshotRedactsRealSecret(t *testing.T) {
	h, _ := newTestHub(t, func(c *TermHubConfig) {
		c.OutputPolicyGate = DefaultRulesOutputPolicyGate{}
	})
	st := NewWorkerTermState()
	st.LastSnapshot = map[string]any{"type": "snapshot", "screen": "gh ghp_1234567890abcdefghijklmnopqrstuvwxAB x"}
	h.registry.Put("w1", st)
	out, err := h.GetLastSnapshot(bg(), "w1", newBrowserWS("r"))
	mustEqual(t, err, nil, "no err")
	mustEqual(t, out["screen"].(string), "gh [GITHUB_TOKEN_REDACTED] x", "read-path redacts GitHub token")
	mustEqual(t, st.LastSnapshot["screen"].(string), "gh ghp_1234567890abcdefghijklmnopqrstuvwxAB x", "stored snapshot untouched") // pragma: allowlist secret
}

// --- differential parity vs Python StreamRedactor -------------------------

// TestStreamRedactionCorpus replays stream_redaction_golden: the rules that ship, and what
// each set of rules makes of a text.
func TestStreamRedactionCorpus(t *testing.T) {
	raw, err := os.ReadFile("../../provide-uterm-ts/testdata/stream_redaction_golden.json")
	if err != nil {
		t.Fatal(err)
	}
	type row struct{ Input, Output string }
	var corpus struct {
		DefaultRules []RedactionRule `json:"default_rules"`
		Default      []row
		CustomRules  []RedactionRule `json:"custom_rules"`
		Custom       []row
		UniformRules []RedactionRule `json:"uniform_rules"`
		Uniform      []row
		Empty        []row
	}
	if err := json.Unmarshal(raw, &corpus); err != nil {
		t.Fatal(err)
	}
	shipped := DefaultRules()
	for i := range corpus.DefaultRules { // Python escapes the quotes
		corpus.DefaultRules[i].Pattern = strings.ReplaceAll(corpus.DefaultRules[i].Pattern, `\"`, `"`)
	}
	if !slices.Equal(shipped, corpus.DefaultRules) {
		t.Errorf("the rules are\n%q, want\n%q", shipped, corpus.DefaultRules)
	}
	for _, set := range []struct {
		name  string
		rules []RedactionRule
		rows  []row
	}{
		{"default", shipped, corpus.Default}, {"custom", corpus.CustomRules, corpus.Custom},
		{"uniform", corpus.UniformRules, corpus.Uniform}, {"empty", nil, corpus.Empty},
	} {
		if len(set.rows) == 0 {
			t.Errorf("%s has no rows", set.name)
		}
		redactor := NewStreamRedactor(set.rules)
		for _, row := range set.rows {
			if got := redactor.Redact(row.Input); got != row.Output {
				t.Errorf("%s: %q becomes %q, want %q", set.name, row.Input, got, row.Output)
			}
		}
	}
}

// growth is how much longer do takes for four times the text: the least of what a few
// tries say, for a machine with other work to do makes one of them long.
func growth(do func(string), text string) float64 {
	quickest := func(text string) time.Duration {
		best := time.Hour
		for range 5 {
			began := time.Now()
			do(text)
			best = min(best, time.Since(began))
		}
		return best
	}
	least := math.Inf(1)
	for try := 0; try < 5 && least > 6; try++ {
		least = min(least, float64(quickest(strings.Repeat(text, 4)))/float64(quickest(text)))
	}
	return least
}

// What nearly is a secret, over and over, costs no more than its length.
func TestRedactionTakesAsLongAsTheTextIs(t *testing.T) {
	redactor := NewStreamRedactor(DefaultRules())
	for _, almost := range []string{
		"-----BEGIN PRIVATE KEY-----\n", "eyJ-", "eyJa.", "eyJa.eyJ", "password password ", "aws_secret_access_key=", // pragma: allowlist secret
		"token=", "xoxb-1-", "authorization: ", "gho_",
	} {
		if times := growth(func(text string) { redactor.Redact(text) }, strings.Repeat(almost, 1<<12/len(almost))); times > 8 {
			t.Errorf("%q: four times the text takes %.1f times as long", almost, times)
		}
	}
}
