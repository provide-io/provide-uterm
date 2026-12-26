//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package serverconfig

import (
	"errors"
	"fmt"
	"maps"
	"math"
	"os"
	"path/filepath"
	"reflect"
	"regexp"

	toml "github.com/pelletier/go-toml/v2"
)

// absPath is filepath.Abs, swappable in tests: Abs only fails when os.Getwd
// does, which a test cannot provoke portably.
var absPath = filepath.Abs

// tableSections mirrors config._TABLE_SECTIONS (the sections whose value MUST
// be a TOML table).
var tableSections = []string{
	"server", "auth", "ui", "recording", "profiles",
	"security", "tunnel", "webhooks", "pam", "control_plane",
}

// pyTypeName maps a decoded Go value to the Python type name used in the
// "[section] must be a table (got X)" error.
func pyTypeName(v any) string {
	switch v.(type) {
	case []any:
		return "list"
	case string:
		return "str"
	case bool:
		return "bool"
	case int64, int:
		return "int"
	case float64:
		return "float"
	case map[string]any:
		return "dict"
	case nil:
		return "NoneType"
	default:
		return fmt.Sprintf("%T", v)
	}
}

// ConfigFromMapping builds a validated config from a plain mapping (the Go
// equivalent of config.config_from_mapping: user values deep-merge over the
// defaults, then per-model validators run). Keys and messages mirror Python; a
// setting that is misspelt or of the wrong type is told by its name too.
func ConfigFromMapping(data map[string]any) (*UtermServerConfig, error) {
	for _, section := range tableSections {
		if v, present := data[section]; present {
			if _, ok := v.(map[string]any); !ok {
				return nil, fmt.Errorf("[%s] must be a table (got %s)", section, pyTypeName(v))
			}
		}
	}
	if err := refuseNonFinite(data); err != nil {
		return nil, err
	}
	if err := refuseCaptureSocketModeType(data); err != nil {
		return nil, err
	}

	cfg := DefaultServerConfig()
	cfg.Server.AssumePublicBaseURL("") // it follows from the host and the port, which may not be the defaults
	settings := maps.Clone(data)
	delete(settings, "sessions")
	delete(settings, "graphical_targets")
	if err := setFields(reflect.ValueOf(cfg).Elem(), settings, ""); err != nil {
		return nil, err
	}
	if err := applySessions(cfg, data); err != nil {
		return nil, err
	}
	if err := applyGraphicalTargets(cfg, data); err != nil {
		return nil, err
	}

	// Post-decode normalizers (Pydantic model/field validators).
	normalizeUI(&cfg.UI)
	deriveServerURL(&cfg.Server)
	cfg.Recording.Directory = pyPath(cfg.Recording.Directory)
	cfg.Profiles.Directory = pyPath(cfg.Profiles.Directory)
	if err := runValidators(cfg); err != nil {
		return nil, err
	}
	return cfg, nil
}

func applySessions(cfg *UtermServerConfig, data map[string]any) error {
	raw, present := data["sessions"]
	if !present {
		return nil // keep the default session
	}
	list, ok := raw.([]any)
	if !ok {
		return settingError("sessions", "Input should be a valid list")
	}
	out := []SessionDefinition{}
	for i, entry := range list {
		m, ok := entry.(map[string]any)
		if !ok {
			continue // skip non-dict entries (parity with config_from_mapping)
		}
		sd, err := sessionFromMapping(m, fmt.Sprintf("sessions[%d]", i))
		if err != nil {
			return err
		}
		out = append(out, sd)
	}
	cfg.Sessions = out
	return nil
}

// PlainGraphicalTarget is what a [[graphical_targets]] entry is that says nothing.
func PlainGraphicalTarget() GraphicalTargetConfig {
	return GraphicalTargetConfig{Protocol: "rfb", Enabled: true, Width: 640, Height: 480}
}

// applyGraphicalTargets reads [[graphical_targets]]. A blank target_id is left
// blank (SeedGraphicalTargets assigns one).
func applyGraphicalTargets(cfg *UtermServerConfig, data map[string]any) error {
	raw, present := data["graphical_targets"]
	if !present {
		return nil
	}
	list, ok := raw.([]any)
	if !ok {
		return settingError("graphical_targets", "Input should be a valid list")
	}
	cfg.GraphicalTargets = make([]GraphicalTargetConfig, len(list))
	for i, entry := range list {
		target := &cfg.GraphicalTargets[i]
		*target = PlainGraphicalTarget()
		if err := setValue(reflect.ValueOf(target).Elem(), entry, fmt.Sprintf("graphical_targets[%d]", i)); err != nil {
			return err
		}
	}
	return nil
}

func runValidators(cfg *UtermServerConfig) error {
	if !inSet(cfg.Environment, "dev", "production") {
		return literalError("environment", "dev", "production")
	}
	if !inSet(cfg.JoinScreenTimeout, "keep", "retry", "warn") {
		return literalError("join_screen_timeout", "keep", "retry", "warn")
	}
	if !inSet(cfg.WorkerFrameOnInvalid, "drop", "reject") {
		return literalError("worker_frame_on_invalid", "drop", "reject")
	}
	if err := validateAuth(&cfg.Auth); err != nil {
		return err
	}
	if err := validateControlPlane(&cfg.ControlPlane); err != nil {
		return err
	}
	if err := validateRecording(&cfg.Recording); err != nil {
		return err
	}
	if err := validateSecurity(&cfg.Security); err != nil {
		return err
	}
	if err := validateTunnel(&cfg.Tunnel); err != nil {
		return err
	}
	if err := validatePam(&cfg.Pam); err != nil {
		return err
	}
	if err := validateGovernance(&cfg.Governance); err != nil {
		return err
	}
	if err := validateAudit(&cfg.Audit); err != nil {
		return err
	}
	if err := validateSessionPersistence(&cfg.SessionPersistence); err != nil {
		return err
	}
	if cfg.MaxWorkers < 1 {
		return fmt.Errorf("max_workers must be >= 1, got: %d", cfg.MaxWorkers)
	}
	// Refused at load, not at first use: a server that boots with a nonsense
	// limit and discovers it later is a server running unprotected.
	if err := validateRateLimit("rest_acquire_rate_limit_per_sec", cfg.RestAcquireRateLimitPerSec); err != nil {
		return err
	}
	if err := validateRateLimit("rest_send_rate_limit_per_sec", cfg.RestSendRateLimitPerSec); err != nil {
		return err
	}
	// The browser ceiling shares the validator because it shares the bucket, and
	// it needs it more than its REST siblings do: those are clamped to the floor
	// by hub.NewRateLimiter, while this one reaches hub.TokenBucket unclamped
	// from server.newBrowserBuckets, so a sub-floor value denied every browser
	// message for the life of the process.
	return validateRateLimit("browser_rate_limit_per_sec", cfg.BrowserRateLimitPerSec)
}

// LoadServerConfig loads server config from a TOML file, or returns the
// default config when path is empty. It mirrors config.load_server_config,
// including resolving a relative recording.directory against the config file's
// parent directory.
func LoadServerConfig(path string) (*UtermServerConfig, error) {
	if path == "" {
		return DefaultServerConfig(), nil
	}
	raw, err := os.ReadFile(path) //nolint:gosec // path is operator-supplied config
	if err != nil {
		return nil, err
	}
	var data map[string]any
	if err := toml.Unmarshal(raw, &data); err != nil {
		return nil, syntaxError(err)
	}
	cfg, err := ConfigFromMapping(data)
	if err != nil {
		return nil, err
	}
	if !filepath.IsAbs(cfg.Recording.Directory) {
		abs, err := absPath(filepath.Join(filepath.Dir(path), cfg.Recording.Directory))
		if err != nil {
			return nil, err
		}
		cfg.Recording.Directory = abs
	}
	return cfg, nil
}

// quotedCharacter is the character of the file the TOML reader's words name.
var quotedCharacter = regexp.MustCompile(`:? U\+[0-9A-F]+( '.*')?`)

// syntaxError says what is wrong with a config file and where, and nothing the
// file says: the line may hold a secret. The reader's own error carries the
// lines around the place, so it is not wrapped.
func syntaxError(err error) error {
	words, place := quotedCharacter.ReplaceAllString(err.Error(), ""), ""
	if at := (*toml.DecodeError)(nil); errors.As(err, &at) {
		line, column := at.Position()
		place = fmt.Sprintf(" (line %d, column %d)", line, column)
	}
	return errors.New(words + place)
}

// refuseNonFinite refuses a nan or inf (TOML has literals for both) for a setting
// whose own refusal names what it accepts, before setFields refuses it in general.
func refuseNonFinite(data map[string]any) error {
	nonFinite := func(value any) (float64, bool) {
		v, ok := value.(float64)
		return v, ok && (math.IsNaN(v) || math.IsInf(v, 0))
	}
	rec, _ := data["recording"].(map[string]any)
	if v, bad := nonFinite(rec["screen_interval_s"]); bad {
		return screenIntervalError(v)
	}
	for _, name := range []string{"rest_acquire_rate_limit_per_sec", "rest_send_rate_limit_per_sec", "browser_rate_limit_per_sec"} {
		if v, bad := nonFinite(data[name]); bad {
			return rateLimitError(name, v)
		}
	}
	return nil
}
