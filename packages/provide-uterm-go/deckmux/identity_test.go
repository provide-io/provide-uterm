//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package deckmux

import (
	"crypto/hmac"
	"crypto/sha256"
	"encoding/hex"
	"encoding/json"
	"os"
	"testing"
)

func TestParseIdentityFrameHappyPath(t *testing.T) {
	frame := map[string]any{
		"type": "identity", "version": 1, "subject": "sre:alice",
		"claims":      map[string]any{"role": "oncall", "display_name": "Alice Liddell"},
		"fingerprint": "SHA256:abc", "transport": "ssh",
	}
	got := ParseIdentityFrame(frame, nil)
	if got == nil || got.Subject != "sre:alice" || got.Fingerprint != "SHA256:abc" {
		t.Fatalf("parse: %+v", got)
	}
	if got.Claims["role"] != "oncall" || got.Claims["display_name"] != "Alice Liddell" {
		t.Errorf("claims: %v", got.Claims)
	}
}

func TestParseIdentityFrameRejections(t *testing.T) {
	cases := []struct {
		name  string
		frame map[string]any
	}{
		{"wrong type", map[string]any{"type": "resume", "subject": "x"}},
		{"missing type", map[string]any{"subject": "x"}},
		{"unknown version", map[string]any{"type": "identity", "version": 99, "subject": "x"}},
		{"missing version", map[string]any{"type": "identity", "subject": "x"}},
		{"missing subject", map[string]any{"type": "identity", "version": 1}},
		{"empty subject", map[string]any{"type": "identity", "version": 1, "subject": ""}},
		{"non-string subject", map[string]any{"type": "identity", "version": 1, "subject": 42}},
		{"non-integral version", map[string]any{"type": "identity", "version": 1.5, "subject": "x"}},
		{"string version", map[string]any{"type": "identity", "version": "1", "subject": "x"}},
	}
	for _, c := range cases {
		if got := ParseIdentityFrame(c.frame, nil); got != nil {
			t.Errorf("%s: expected nil, got %+v", c.name, got)
		}
	}
}

func TestParseIdentityFrameVersionForms(t *testing.T) {
	for _, v := range []any{1, int64(1), float64(1), true, json.Number("1"), json.Number("1.0")} {
		frame := map[string]any{"type": "identity", "version": v, "subject": "x"}
		if ParseIdentityFrame(frame, nil) == nil {
			t.Errorf("version %#v (%T) should be accepted", v, v)
		}
	}
}

func TestParseIdentityFrameClaimsAndFingerprintCoercion(t *testing.T) {
	// Malformed claims → empty map.
	f := map[string]any{"type": "identity", "version": 1, "subject": "x", "claims": "not a dict"}
	got := ParseIdentityFrame(f, nil)
	if got == nil || len(got.Claims) != 0 {
		t.Errorf("malformed claims: %+v", got)
	}
	// Missing claims → empty map.
	got = ParseIdentityFrame(map[string]any{"type": "identity", "version": 1, "subject": "x"}, nil)
	if got == nil || got.Claims == nil || len(got.Claims) != 0 || got.Fingerprint != "" {
		t.Errorf("missing claims/fingerprint: %+v", got)
	}
	// Non-string fingerprint → "".
	f = map[string]any{"type": "identity", "version": 1, "subject": "x", "fingerprint": 12345}
	if got := ParseIdentityFrame(f, nil); got == nil || got.Fingerprint != "" {
		t.Errorf("non-string fingerprint: %+v", got)
	}
}

func TestParseIdentityFrameSignature(t *testing.T) {
	// Secret required but signature missing.
	f := map[string]any{"type": "identity", "version": 1, "subject": "x"}
	if ParseIdentityFrame(f, []byte("my-secret")) != nil {
		t.Error("missing signature must reject")
	}
	// Invalid signature.
	f = map[string]any{"type": "identity", "version": 1, "subject": "x", "signature": "bad"}
	if ParseIdentityFrame(f, []byte("my-secret")) != nil {
		t.Error("invalid signature must reject")
	}
}

// TestGoldenSignedIdentity verifies HMAC-signed frames from the real Python
// make_identity — proving the canonical-string + claims-JSON port is exact.
func TestGoldenSignedIdentity(t *testing.T) {
	var cases []struct {
		Secret string         `json:"secret"`
		Frame  map[string]any `json:"frame"`
	}
	decodeUseNumber(t, string(golden["signed_identity"]), &cases)
	if len(cases) == 0 {
		t.Fatal("no signed_identity golden")
	}
	for _, c := range cases {
		got := ParseIdentityFrame(c.Frame, []byte(c.Secret))
		if got == nil {
			t.Errorf("valid signed frame rejected: %v", c.Frame)
			continue
		}
		// Wrong secret must reject.
		if ParseIdentityFrame(c.Frame, []byte(c.Secret+"x")) != nil {
			t.Errorf("wrong secret accepted for subject %q", got.Subject)
		}
		// Tampered subject must reject.
		tampered := cloneFrame(c.Frame)
		tampered["subject"] = got.Subject + "tampered"
		if ParseIdentityFrame(tampered, []byte(c.Secret)) != nil {
			t.Errorf("tampered subject accepted")
		}
	}
}

// TestGoldenIdentityWire decodes frames the way controlchannel.Decoder does
// (UseNumber) and compares the verdict with Python's on the same text.
func TestGoldenIdentityWire(t *testing.T) {
	var cases []struct {
		Raw              string `json:"raw"`
		Secret           string `json:"secret"`
		Accepted         bool   `json:"accepted"`
		AcceptedUnsigned bool   `json:"accepted_unsigned"`
	}
	goldenCase(t, "identity_wire", &cases)
	if len(cases) == 0 {
		t.Fatal("no identity_wire golden")
	}
	for _, c := range cases {
		var frame map[string]any
		decodeUseNumber(t, c.Raw, &frame)
		if got := ParseIdentityFrame(frame, []byte(c.Secret)) != nil; got != c.Accepted {
			t.Errorf("signed %s: accepted = %v, Python %v", c.Raw, got, c.Accepted)
		}
		if got := ParseIdentityFrame(frame, nil) != nil; got != c.AcceptedUnsigned {
			t.Errorf("unsigned %s: accepted = %v, Python %v", c.Raw, got, c.AcceptedUnsigned)
		}
	}
}

func TestGoldenPresenceFromIdentity(t *testing.T) {
	var cases []struct {
		Subject      string         `json:"subject"`
		Claims       map[string]any `json:"claims"`
		ConnectionID string         `json:"connection_id"`
		Role         string         `json:"role"`
		Result       map[string]any `json:"result"`
	}
	goldenCase(t, "presence_from_identity", &cases)
	if len(cases) == 0 {
		t.Fatal("no presence_from_identity golden")
	}
	for _, c := range cases {
		id := &ResolvedIdentity{Subject: c.Subject, Claims: c.Claims}
		p := PresenceFromIdentity(id, c.ConnectionID, nil, c.Role)
		jsonEqualValue(t, c.Subject, p.ToDict(), c.Result)
	}
}

func TestPresenceFromIdentityNonStringClaims(t *testing.T) {
	id := &ResolvedIdentity{Subject: "sre:alice", Claims: map[string]any{
		"display_name": 42, "display": nil, "role": []any{"a", "b"},
	}}
	p := PresenceFromIdentity(id, "c", nil, "")
	if p.Name != "alice" { // falls through to subject tail
		t.Errorf("name = %q", p.Name)
	}
	if p.Role != "" {
		t.Errorf("role = %q", p.Role)
	}
	if p.UserID != "sre:alice" {
		t.Errorf("user_id = %q", p.UserID)
	}
}

func TestPresenceFromIdentityColorRespectsTaken(t *testing.T) {
	def := GenerateColor("probe-conn", nil)
	id := &ResolvedIdentity{Subject: "x", Claims: map[string]any{}}
	p := PresenceFromIdentity(id, "probe-conn", nil, "")
	if p.Color != def {
		t.Errorf("empty taken color = %q, want %q", p.Color, def)
	}
}

func TestIdentityAsPrincipal(t *testing.T) {
	id := &ResolvedIdentity{Subject: "sre:alice", Claims: map[string]any{"display_name": "Alice Liddell"}}
	p := IdentityAsPrincipal(id)
	if p.SubjectID() != "sre:alice" || p.DisplayName() != "Alice Liddell" {
		t.Errorf("principal: %q / %q", p.SubjectID(), p.DisplayName())
	}
	if p.Identity != id {
		t.Error("identity not preserved")
	}
	// Fallback to subject tail.
	if IdentityAsPrincipal(&ResolvedIdentity{Subject: "sre:alice"}).DisplayName() != "alice" {
		t.Error("tail fallback")
	}
	// Fallback to full subject (no tail).
	if IdentityAsPrincipal(&ResolvedIdentity{Subject: "alice"}).DisplayName() != "alice" {
		t.Error("full subject fallback")
	}
	// Fallback to subject when tail is empty.
	if got := IdentityAsPrincipal(&ResolvedIdentity{Subject: "role:"}).DisplayName(); got != "role:" {
		t.Errorf("empty-tail fallback = %q", got)
	}
}

func TestIdentityHelpers(t *testing.T) {
	if firstNonempty("", "", "x") != "x" || firstNonempty("", "") != "" {
		t.Error("firstNonempty")
	}
	if strOrNone(42) != "" || strOrNone("  x  ") != "x" || strOrNone("   ") != "" {
		t.Error("strOrNone")
	}
	if nameFromSubject("alice") != "alice" || nameFromSubject("sre:alice") != "alice" ||
		nameFromSubject("role:") != "" {
		t.Error("nameFromSubject")
	}
}

// TestParseIdentityFrameClaimNumbers signs the text Python produces and checks
// that Go rebuilds it from Go-typed values: json.dumps keeps the ".0" of a float.
func TestParseIdentityFrameClaimNumbers(t *testing.T) {
	secret := []byte("k")
	for _, c := range []struct {
		value any
		text  string
	}{{3.0, "3.0"}, {3, "3"}, {int64(3), "3"}, {json.Number("3.0"), "3.0"}, {json.Number("3"), "3"}, {1.5, "1.5"}} {
		mac := hmac.New(sha256.New, secret)
		mac.Write([]byte(`[1,"x","","",{"n":` + c.text + `}]`))
		frame := map[string]any{
			"type": "identity", "version": 1, "subject": "x",
			"claims": map[string]any{"n": c.value}, "signature": hex.EncodeToString(mac.Sum(nil)),
		}
		if ParseIdentityFrame(frame, secret) == nil {
			t.Errorf("claim %#v must sign as %s", c.value, c.text)
		}
	}
}

// identityCorpus is the shared identity corpus every port replays, recorded from
// Python by packages/provide-uterm-ts/testdata/gen_deckmux_identity_golden.py.
const identityCorpus = "../../provide-uterm-ts/testdata/deckmux_identity_golden.json"

// TestIdentityCorpusVerdicts replays the shared corpus: valid, tampered and
// field-shifted frames, with the identity Python resolved from each.
func TestIdentityCorpusVerdicts(t *testing.T) {
	raw, err := os.ReadFile(identityCorpus)
	if err != nil {
		t.Fatal(err)
	}
	type verdict struct {
		Name        string         `json:"name"`
		Frame       map[string]any `json:"frame"`
		Secret      string         `json:"secret"`
		Accepted    bool           `json:"accepted"`
		Subject     string         `json:"subject"`
		Fingerprint string         `json:"fingerprint"`
		Claims      map[string]any `json:"claims"`
	}
	var corpus struct {
		Secret   string    `json:"secret"`
		Signed   []verdict `json:"signed"`
		Unsigned []verdict `json:"unsigned"`
		Wire     []struct {
			Raw              string `json:"raw"`
			Accepted         bool   `json:"accepted"`
			AcceptedUnsigned bool   `json:"accepted_unsigned"`
		} `json:"wire"`
	}
	decodeUseNumber(t, string(raw), &corpus)
	if len(corpus.Signed) == 0 || len(corpus.Unsigned) == 0 || len(corpus.Wire) == 0 {
		t.Fatal("empty identity corpus")
	}
	for _, c := range corpus.Wire {
		var frame map[string]any
		decodeUseNumber(t, c.Raw, &frame)
		signed, unsigned := ParseIdentityFrame(frame, []byte(corpus.Secret)) != nil, ParseIdentityFrame(frame, nil) != nil
		if signed != c.Accepted || unsigned != c.AcceptedUnsigned {
			t.Errorf("%s: accepted = %v, unsigned %v", c.Raw, signed, unsigned)
		}
	}
	for _, c := range append(corpus.Signed, corpus.Unsigned...) {
		got := ParseIdentityFrame(c.Frame, []byte(c.Secret))
		if (got != nil) != c.Accepted {
			t.Errorf("%s: accepted = %v, Python %v", c.Name, got != nil, c.Accepted)
			continue
		}
		if got == nil {
			continue
		}
		if got.Subject != c.Subject || got.Fingerprint != c.Fingerprint {
			t.Errorf("%s: resolved %+v", c.Name, got)
		}
		jsonEqualValue(t, c.Name, got.Claims, c.Claims)
	}
}

// Whatever a peer puts in a frame, it is "no identity", never a panic.
func TestParseIdentityFrameHostile(t *testing.T) {
	for _, raw := range []string{
		`{"type":"identity","version":1,"subject":"x","signature":"\u00e9\u00e9"}`,
		`{"type":"identity","version":[1],"subject":"x","signature":"00"}`,
		`{"type":"identity","version":{"a":1},"subject":"x","signature":"00"}`,
		`{"type":"identity","version":null,"subject":"x","signature":"00"}`,
		`{"type":["identity"],"version":1,"subject":"x","signature":"00"}`,
		`{"type":"identity","version":1,"subject":["x"],"signature":"00"}`,
		`{"type":"identity","version":1,"subject":"x","signature":["00"]}`,
		`{"type":"identity","version":1,"subject":"x","claims":[1],"fingerprint":{},"transport":3,"signature":"00"}`,
	} {
		var frame map[string]any
		decodeUseNumber(t, raw, &frame)
		if got := ParseIdentityFrame(frame, []byte("k")); got != nil {
			t.Errorf("%s: resolved %+v", raw, got)
		}
	}
	if ParseIdentityFrame(nil, []byte("k")) != nil {
		t.Error("nil frame resolved")
	}
}

// Claims Python's json.dumps could not have signed cannot verify.
func TestParseIdentityFrameUnencodableClaims(t *testing.T) {
	frame := map[string]any{
		"type": "identity", "version": 1, "subject": "x", "signature": "00",
		"claims": map[string]any{"c": struct{}{}},
	}
	if ParseIdentityFrame(frame, []byte("k")) != nil {
		t.Error("unencodable claims must reject")
	}
}

// --- helpers ---

func cloneFrame(f map[string]any) map[string]any {
	out := make(map[string]any, len(f))
	for k, v := range f {
		out[k] = v
	}
	return out
}

func jsonEqualValue(t *testing.T, label string, got, want any) {
	t.Helper()
	gj := mustJSON(t, got)
	wj := mustJSON(t, want)
	if gj != wj {
		t.Errorf("%s mismatch:\n  got:  %s\n  want: %s", label, gj, wj)
	}
}
