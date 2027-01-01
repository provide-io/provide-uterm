//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package serverconfig

import (
	"math"
	"os"
	"path/filepath"
	"testing"
	"time"

	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/pynumber"
)

func loadText(t *testing.T, text string) (*UtermServerConfig, error) {
	t.Helper()
	path := filepath.Join(t.TempDir(), "server.toml")
	if err := os.WriteFile(path, []byte(text), 0o600); err != nil {
		t.Fatal(err)
	}
	return LoadServerConfig(path)
}

// No setting of the wrong type is passed over: it is read as the reference reads
// it, or keeps the server from starting.
func TestASettingOfTheWrongTypeIsNotIgnored(t *testing.T) {
	for text, want := range map[string]string{
		`audit = "x"`:                                                 "audit: Input should be a valid dictionary or instance of AuditConfig",
		`governance = 5`:                                              "governance: Input should be a valid dictionary or instance of GovernanceConfig",
		`session_persistence = [1]`:                                   "session_persistence: Input should be a valid dictionary or instance of SessionPersistenceConfig",
		`session_idle_timeout_s = "soon"`:                             "session_idle_timeout_s: Input should be a valid integer, unable to parse string as an integer",
		`session_idle_timeout_s = 1e300`:                              "session_idle_timeout_s: Input should be a valid integer",
		`max_connections_per_principal=[]`:                            "max_connections_per_principal: Input should be a valid integer",
		`fanout_allow_unknown_members = 2`:                            "fanout_allow_unknown_members: Input should be a valid boolean, unable to interpret input",
		`environment = 5`:                                             "environment: Input should be a valid string",
		`worker_frame_on_invalid = "keep"`:                            "worker_frame_on_invalid: Input should be 'drop' or 'reject'",
		`sessions = "x"`:                                              "sessions: Input should be a valid list",
		`graphical_targets = [5]`:                                     "graphical_targets[0]: Input should be a valid dictionary or instance of GraphicalTargetConfig",
		"[server]\ntitle = 2026-01-01":                                "server.title: Input should be a valid string",
		"[server]\nallowed_origins = [5]":                             "server.allowed_origins[0]: Input should be a valid string",
		"[governance]\nauthz_webhook_timeout_s = inf":                 "governance.authz_webhook_timeout_s: Input should be a finite number",
		"[governance]\nauthz_webhook_timeout_s = \"nan\"":             "governance.authz_webhook_timeout_s: Input should be a finite number",
		"[governance]\nauthz_webhook_timeout_s = []":                  "governance.authz_webhook_timeout_s: Input should be a valid number",
		"[[sessions]]\nsession_id = 5":                                "sessions[0].session_id: Input should be a valid string",
		"[[sessions]]\nsession_id = \"s\"\nauto_start = \"maybe\"":    "sessions[0].auto_start: Input should be a valid boolean, unable to interpret input",
		"[[sessions]]\nsession_id = \"s\"\nconnector_config = 5":      "sessions[0].connector_config: Input should be a valid dictionary",
		"[[sessions]]\nsession_id = \"s\"\nkeystroke_queue = \"x\"":   "sessions[0].keystroke_queue: Input should be 'display' or 'replay'",
		"[[sessions]]\nsession_id = \"s\"\ncreated_at = \"monday\"":   "sessions[0].created_at: Input should be a valid datetime",
		"[[sessions]]\nsession_id = \"s\"\ncreated_at = 12:00:00":     "sessions[0].created_at: Input should be a valid datetime",
		"[[sessions]]\nsession_id = \"s\"\nconnector_type = \"no\"":   `invalid connector_type for 's': 'no' — must be one of ['external', 'pty', 'pty_capture', 'shell', 'ssh', 'telnet', 'ushell', 'websocket']`,
		"[[sessions]]\nsession_id = \"s\"\nvisibility = [\"public\"]": `invalid visibility for s: ['public']`,
	} {
		if cfg, err := loadText(t, text); err == nil || err.Error() != want {
			t.Errorf("%s: %+v, %v", text, cfg, err)
		}
	}
	cfg, err := loadText(t, `
session_idle_timeout_s = "3600"
session_retention_s = 60.0
browser_rate_limit_per_sec = "10"
fanout_allow_unknown_members = "yes"
[[sessions]]
session_id = "s"
auto_start = "no"
ephemeral = 1
presence = "on"
recording_enabled = "true"
auto_transfer_idle_s = "5"
owner = "me"
tags = ["a", "b"]
created_at = 2026-01-02T03:04:05Z
`)
	if err != nil {
		t.Fatal(err)
	}
	s := cfg.Sessions[0]
	if cfg.SessionIdleTimeoutS != 3600 || cfg.SessionRetentionS != 60 || cfg.BrowserRateLimitPerSec != 10 || !cfg.FanoutAllowUnknownMembers ||
		s.AutoStart || !s.Ephemeral || !s.Presence || !*s.RecordingEnabled || s.AutoTransferIdleS != 5 || *s.Owner != "me" || len(s.Tags) != 2 ||
		!s.CreatedAt.Equal(time.Date(2026, 1, 2, 3, 4, 5, 0, time.UTC)) {
		t.Errorf("%+v, %+v", cfg, s)
	}
}

func TestWhenASessionWasCreated(t *testing.T) {
	noon := time.Date(2026, 1, 2, 12, 0, 0, 0, time.UTC)
	local := time.Date(2026, 1, 2, 12, 0, 0, 0, time.Local)
	for value, want := range map[string]time.Time{
		`2026-01-02T12:00:00Z`:        noon,
		`2026-01-02T14:00:00+02:00`:   noon,
		`"2026-01-02T12:00:00Z"`:      noon,
		`"2026-01-02T14:00:00+02:00"`: noon,
		`2026-01-02T12:00:00`:         local,
		`"2026-01-02T12:00:00"`:       local,
	} {
		cfg, err := loadText(t, "[[sessions]]\nsession_id = \"s\"\ncreated_at = "+value)
		if err != nil || !cfg.Sessions[0].CreatedAt.Equal(want) {
			t.Errorf("%s: %+v, %v", value, cfg, err)
		}
	}
}

// Rates name what they accept, here as in their own check.
func TestARateThatIsNotFinite(t *testing.T) {
	for _, value := range []float64{math.NaN(), math.Inf(1), math.Inf(-1)} {
		if err := validateRateLimit("rate", value); err == nil || err.Error() != "rate must be a finite number >= 1.0, got: "+pynumber.Repr(value) {
			t.Errorf("%v: %v", value, err)
		}
	}
}
