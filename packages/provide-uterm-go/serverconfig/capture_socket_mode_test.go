//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package serverconfig

import (
	"bytes"
	"encoding/json"
	"os"
	"path/filepath"
	"slices"
	"strings"
	"testing"

	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/sharedcorpus"
)

const (
	captureModeNotAnInteger = "pam.capture_socket_mode must be an integer: 0o600 or 0o660"
	captureModeRefused      = "pam.capture_socket_mode must be 0o600 or 0o660, got: "
)

// The mode is owner-only by default; owner-only and owner-and-group are read
// from a mapping and from TOML written in octal.
func TestCaptureSocketModeDefaultsAndIsRead(t *testing.T) {
	if got := DefaultServerConfig().Pam.CaptureSocketMode; got != 0o600 {
		t.Fatalf("default = %o", got)
	}
	for _, mode := range []any{int64(0o600), int64(0o660), 0o660} {
		cfg, err := ConfigFromMapping(map[string]any{"pam": map[string]any{"capture_socket_mode": mode}})
		if err != nil {
			t.Fatal(err)
		}
		if cfg.Pam.CaptureSocketMode != 0o600 && cfg.Pam.CaptureSocketMode != 0o660 {
			t.Fatalf("%v read as %o", mode, cfg.Pam.CaptureSocketMode)
		}
	}
	path := filepath.Join(t.TempDir(), "server.toml")
	if err := os.WriteFile(path, []byte("[pam]\ncapture_socket_mode = 0o660\n"), 0o600); err != nil {
		t.Fatal(err)
	}
	cfg, err := LoadServerConfig(path)
	if err != nil {
		t.Fatal(err)
	}
	if cfg.Pam.CaptureSocketMode != 0o660 {
		t.Fatalf("loaded %o", cfg.Pam.CaptureSocketMode)
	}
}

// Any other mode is refused, quoted as Python's oct() writes it.
func TestCaptureSocketModeRefusesAnyOtherMode(t *testing.T) {
	for _, tc := range []struct {
		mode  any
		shown string
	}{
		{int64(0o666), "0o666"}, {int64(0o664), "0o664"}, {int64(0o640), "0o640"}, {int64(0o700), "0o700"},
		{int64(0o770), "0o770"}, {int64(0o2660), "0o2660"}, {int64(0), "0o0"}, {int64(-1), "-0o1"},
		{-0o600, "-0o600"},
	} {
		_, err := ConfigFromMapping(map[string]any{"pam": map[string]any{"capture_socket_mode": tc.mode}})
		if err == nil || err.Error() != captureModeRefused+tc.shown {
			t.Fatalf("%v: err = %v, want %q", tc.mode, err, captureModeRefused+tc.shown)
		}
	}
}

// A value that is not an integer is refused before it is decoded, so neither
// a string nor a float nor a bool is read as a number.
func TestCaptureSocketModeRefusesWhatIsNotAnInteger(t *testing.T) {
	for _, mode := range []any{"0o660", "432", 432.0, true, nil, []any{int64(432)}} {
		_, err := ConfigFromMapping(map[string]any{"pam": map[string]any{"capture_socket_mode": mode}})
		if err == nil || err.Error() != captureModeNotAnInteger {
			t.Fatalf("%#v: err = %v, want %q", mode, err, captureModeNotAnInteger)
		}
	}
}

// fromJSONNumbers is v with each json.Number read as the reference wrote it:
// an int64 when it has no fraction or exponent (TOML's integer), a float64
// otherwise (TOML's float). Plain JSON decoding would make 432 and 432.0 the
// same float64, and the type check tells them apart on purpose.
func fromJSONNumbers(t *testing.T, v any) any {
	t.Helper()
	switch x := v.(type) {
	case json.Number:
		if n, err := x.Int64(); err == nil && !strings.ContainsAny(x.String(), ".eE") {
			return n
		}
		f, err := x.Float64()
		if err != nil {
			t.Fatal(err)
		}
		return f
	case []any:
		out := make([]any, len(x))
		for i, item := range x {
			out[i] = fromJSONNumbers(t, item)
		}
		return out
	case map[string]any:
		out := make(map[string]any, len(x))
		for k, item := range x {
			out[k] = fromJSONNumbers(t, item)
		}
		return out
	default:
		return v
	}
}

// The PamConfig cases of the shared corpus (gen_serverconfig_golden.py) are
// accepted or refused, with the reference's text, as Python does.
func TestPamConfigMatchesReferenceCorpus(t *testing.T) {
	type pamCase struct {
		Name   string         `json:"name"`
		Model  string         `json:"model"`
		Kwargs map[string]any `json:"kwargs"`
		Error  *string        `json:"error"`
	}
	var golden struct {
		Models []pamCase `json:"models"`
		Owner  []pamCase `json:"pam_owner"`
	}
	decoder := json.NewDecoder(bytes.NewReader(sharedCorpus(t, "serverconfig_golden.json")))
	decoder.UseNumber()
	if err := decoder.Decode(&golden); err != nil {
		t.Fatal(err)
	}
	modes := slices.DeleteFunc(golden.Models, func(c pamCase) bool { return c.Model != "PamConfig" })
	if len(modes) == 0 || len(golden.Owner) == 0 {
		t.Fatalf("the corpus recorded %d models and %d owner cases", len(modes), len(golden.Owner))
	}
	for _, c := range append(modes, golden.Owner...) {
		_, err := ConfigFromMapping(map[string]any{"pam": fromJSONNumbers(t, c.Kwargs)})
		switch {
		case c.Error == nil && err != nil:
			t.Errorf("%s: refused: %v", c.Name, err)
		case c.Error != nil && (err == nil || err.Error() != *c.Error):
			t.Errorf("%s: err = %v, want %q", c.Name, err, *c.Error)
		}
	}
}

func TestPamRefusesAnOwnerAndATimeoutThatMeanNothing(t *testing.T) {
	for key, value := range map[string]any{
		"capture_owner":                "root",
		"capture_owner_hook_timeout_s": 0,
	} {
		if _, err := ConfigFromMapping(map[string]any{"pam": map[string]any{key: value}}); err == nil || !strings.Contains(err.Error(), key) {
			t.Errorf("pam.%s = %v: err = %v", key, value, err)
		}
	}
}

// sharedCorpus reads one of the corpora every port replays.
func sharedCorpus(t *testing.T, name string) []byte {
	t.Helper()
	blob, err := os.ReadFile(sharedcorpus.Path(t, name))
	if err != nil {
		t.Fatal(err)
	}
	return blob
}

// Anybody can sign with a blank secret, and so answer who owns a login.
func TestAnOwnerHookNeedsASecretThatIsOne(t *testing.T) {
	hook := map[string]any{"capture_owner": "hook", "capture_owner_hook_url": "https://owners.example/"}
	for secret, usable := range map[string]bool{"": false, " \t": false, "between us": true} {
		hook["capture_owner_hook_secret"] = secret // pragma: allowlist secret
		_, err := ConfigFromMapping(map[string]any{"pam": hook})
		if usable != (err == nil) || (err != nil && err.Error() != "pam.capture_owner_hook_secret is required when pam.capture_owner is hook") {
			t.Errorf("%q: %v", secret, err)
		}
	}
}

func TestCaptureOwnerConfiguration(t *testing.T) {
	url := "https://example.org/hook"
	secret := t.Name()
	cfg := DefaultServerConfig().Pam
	if err := validatePam(&cfg); err != nil || cfg.CaptureOwnerHookTimeoutS != 1 {
		t.Fatalf("default timeout %v: %v", cfg.CaptureOwnerHookTimeoutS, err)
	}
	for _, tc := range []struct {
		owner      string
		timeout    float64
		url        *string
		configured bool
		problem    string
	}{
		{"bad", 1, nil, false, "pam.capture_owner"},
		{"none", 0, nil, false, "pam.capture_owner_hook_timeout_s"},
		{"none", 0.09, nil, false, "pam.capture_owner_hook_timeout_s"},
		{"none", 5.01, nil, false, "pam.capture_owner_hook_timeout_s"},
		{"hook", 1, nil, false, "pam.capture_owner_hook_url"},
		{"hook", 1, &url, false, "pam.capture_owner_hook_secret"},
		{"hook", 0.1, &url, true, ""},
		{"hook", 5, &url, true, ""},
	} {
		c := cfg
		c.CaptureOwner = tc.owner
		c.CaptureOwnerHookTimeoutS = tc.timeout
		c.CaptureOwnerHookURL = tc.url
		if tc.configured {
			c.CaptureOwnerHookSecret = &secret
		}
		err := validatePam(&c)
		if (err == nil) != (tc.problem == "") || (err != nil && !strings.Contains(err.Error(), tc.problem)) {
			t.Errorf("owner %q timeout %g: got %v, want %q", tc.owner, tc.timeout, err, tc.problem)
		}
	}
}
