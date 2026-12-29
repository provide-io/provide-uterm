//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package gatewaypass

import (
	"crypto/ecdsa"
	"crypto/x509"
	"encoding/json"
	"encoding/pem"
	"errors"
	"maps"
	"os"
	"reflect"
	"strings"
	"testing"
	"time"

	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/sharedcorpus"
)

type said struct {
	Gateway     string `json:"gateway"`
	Audience    string `json:"audience"`
	IssuedAt    int64  `json:"issued_at"`
	ExpiresAt   int64  `json:"expires_at"`
	ID          string `json:"pass_id"`
	Act         string `json:"act"`
	Fingerprint string `json:"fingerprint"`
	Address     string `json:"address"`
	SessionID   string `json:"session_id"`
}

type row struct {
	Name             string
	Authorization    []string
	OtherCredentials bool `json:"other_credentials"`
	Act              string
	SessionID        string `json:"session_id"`
	Now              float64
	Server           struct {
		Skew      *int     `json:"clock_skew_seconds"`
		StartedAt *float64 `json:"started_at"`
	}
	Allowed    bool
	Pass       *said
	Refused    string
	Proved     bool
	Remembered int
}

type corpus struct {
	Limits map[string]any
	Server struct {
		Audience  string
		Skew      int     `json:"clock_skew_seconds"`
		StartedAt float64 `json:"started_at"`
		Gateways  []string
	}
	Keys map[string]struct {
		Private string `json:"private_pem"`
		Public  string `json:"public_pem"`
	}
	Passes    []row
	Histories []struct {
		Name  string
		Limit int
		Steps []row
	}
	Carries []struct {
		Authorization []string
		Carries       bool
	}
	Audiences []struct {
		URL      string
		Audience *string
		Safe     bool
	}
	GatewayIDs []struct {
		ID    string
		Valid bool
	} `json:"gateway_ids"`
	PublicKeys []struct {
		Name, PEM string
		Error     string
	} `json:"public_keys"`
	Made []struct {
		Act       string
		SessionID string `json:"session_id"`
		Now       float64
		Header    map[string]any
		Claims    map[string]any
	}
}

func readCorpus(t *testing.T) (all corpus) {
	t.Helper()
	raw, err := os.ReadFile(sharedcorpus.Path(t, "gatewaypass_golden.json"))
	if err != nil {
		t.Fatal(err)
	}
	if err := json.Unmarshal(raw, &all); err != nil || len(all.Passes) == 0 || len(all.Histories) == 0 {
		t.Fatalf("%d passes, %v", len(all.Passes), err)
	}
	return all
}

func (c *corpus) verifier(t *testing.T) *Verifier {
	t.Helper()
	v := &Verifier{
		Gateways: map[string]*ecdsa.PublicKey{}, Audience: c.Server.Audience, SkewS: c.Server.Skew,
		StartedAt: c.Server.StartedAt, Allow: func(string) bool { return true }, Used: NewUsed(MaxUsed),
	}
	for _, name := range c.Server.Gateways {
		key, err := LoadKey(c.Keys[name].Public)
		if err != nil {
			t.Fatal(err)
		}
		v.Gateways[name] = key
	}
	return v
}

// check holds what v makes of a row to what the reference does.
func (r row) check(t *testing.T, v *Verifier) {
	t.Helper()
	got, err := v.Verify(Request{r.Authorization, r.OtherCredentials, r.Act, r.SessionID, r.Now})
	if r.Pass != nil {
		if err != nil || said(*got) != *r.Pass {
			t.Errorf("%s: %+v, %v", r.Name, got, err)
		}
		return
	}
	var refusal *RefusedError
	if got != nil || !errors.As(err, &refusal) || refusal.Reason != r.Refused || (refusal.Said != nil) != r.Proved ||
		!strings.HasSuffix(err.Error(), r.Refused) {
		t.Errorf("%s: %v, want %s, proved %v", r.Name, err, r.Refused, r.Proved)
	}
}

func TestPassesCorpus(t *testing.T) {
	all := readCorpus(t)
	for _, r := range all.Passes {
		v := all.verifier(t)
		if r.Server.Skew != nil {
			v.SkewS = *r.Server.Skew
		}
		if r.Server.StartedAt != nil {
			v.StartedAt = *r.Server.StartedAt
		}
		r.check(t, v)
	}
}

func TestHistoriesCorpus(t *testing.T) {
	all := readCorpus(t)
	for _, history := range all.Histories {
		v := all.verifier(t)
		v.Used = NewUsed(history.Limit)
		for i, step := range history.Steps {
			step.Name = history.Name + ", " + step.Name
			v.Allow = func(string) bool { return step.Allowed }
			step.check(t, v)
			if v.Used.Len() != step.Remembered {
				t.Errorf("%s: step %d: %d are remembered, want %d", history.Name, i, v.Used.Len(), step.Remembered)
			}
		}
	}
}

func TestWhatAGatewayIsCorpus(t *testing.T) {
	all := readCorpus(t)
	for _, r := range all.Carries {
		if got := Carries(r.Authorization); got != r.Carries {
			t.Errorf("%.60q: %v", r.Authorization, got)
		}
	}
	for _, r := range all.Audiences {
		got, err := Audience(r.URL)
		if (err == nil) != (r.Audience != nil) || err == nil && got != *r.Audience {
			t.Errorf("%q: %q, %v", r.URL, got, err)
		}
		if IsSafeOrigin(got) != r.Safe {
			t.Errorf("%q: safe is %v", r.URL, !r.Safe)
		}
	}
	for _, r := range all.GatewayIDs {
		if got := IsGatewayID(r.ID); got != r.Valid {
			t.Errorf("%q: %v", r.ID, got)
		}
	}
	for _, r := range all.PublicKeys {
		if _, err := LoadKey(r.PEM); (err == nil) != (r.Error == "") || err != nil && err.Error() != r.Error {
			t.Errorf("%s: %v, want %q", r.Name, err, r.Error)
		}
	}
	if _, err := LoadKey("-----BEGIN PUBLIC KEY-----\nAAAA\n-----END PUBLIC KEY-----\n"); err == nil {
		t.Error("three zeros are a key")
	}
	limits := map[string]any{
		"scheme": Scheme, "lifetime_s": float64(LifetimeS), "max_lifetime_s": float64(MaxLifetimeS),
		"max_skew_s": float64(MaxSkewS), "max_ahead_s": float64(MaxAheadS), "max_used": float64(MaxUsed), "max_chars": float64(MaxChars),
	}
	if !maps.Equal(limits, all.Limits) {
		t.Errorf("the limits are %v, want %v", limits, all.Limits)
	}
}

func TestMadeCorpus(t *testing.T) {
	all := readCorpus(t)
	block, _ := pem.Decode([]byte(all.Keys["office"].Private))
	private, err := x509.ParsePKCS8PrivateKey(block.Bytes)
	if err != nil {
		t.Fatal(err)
	}
	for _, r := range all.Made {
		text := func(name string) string { return r.Claims[name].(string) }
		order := Order{text("iss"), text("aud"), r.Act, text("fp"), text("ip"), r.SessionID, time.UnixMilli(int64(r.Now * 1000))}
		made, again := Make(private.(*ecdsa.PrivateKey), order), Make(private.(*ecdsa.PrivateKey), order)
		_, header, claims, _, ok := read(made)
		_, _, others, _, _ := read(again)
		if !ok || claims["jti"] == others["jti"] {
			t.Fatalf("%.80s and %.80s", made, again)
		}
		delete(claims, "jti")
		if !sameJSON(t, header, r.Header) || !sameJSON(t, claims, r.Claims) {
			t.Errorf("%v %v, want %v %v", header, claims, r.Header, r.Claims)
		}
		if _, err := all.verifier(t).Verify(Request{[]string{made}, false, r.Act, r.SessionID, r.Now}); err != nil {
			t.Error(err)
		}
	}
}

func sameJSON(t *testing.T, one, other map[string]any) bool {
	t.Helper()
	var read map[string]any
	raw, err := json.Marshal(one)
	if err != nil {
		t.Fatal(err)
	}
	if err := json.Unmarshal(raw, &read); err != nil {
		t.Fatal(err)
	}
	return reflect.DeepEqual(read, other)
}

// A name that comes twice counts inside another value as well.
func TestObjectsWithoutDoubt(t *testing.T) {
	for text, want := range map[string]bool{
		`{"a":[1,{"b":2}],"c":{}}`: true, `{"a":{"b":1,"b":2}}`: false, `{"a":[{"b":1,"b":2}]}`: false, `[1]`: false,
	} {
		if _, ok := object([]byte(text)); ok != want {
			t.Errorf("%s: %v", text, ok)
		}
	}
}
