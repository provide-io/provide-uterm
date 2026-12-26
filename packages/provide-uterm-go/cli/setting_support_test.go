//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package cli

import (
	"context"
	"encoding/json"
	"log/slog"
	"maps"
	"os"
	"reflect"
	"regexp"
	"slices"
	"strings"
	"testing"

	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/serverconfig"
)

// telltale is a value that would betray itself in a message.
const telltale = "telltale"

// configured is a configuration that data makes, over the defaults.
func configured(t *testing.T, data map[string]any) *serverconfig.UtermServerConfig {
	t.Helper()
	cfg, err := serverconfig.ConfigFromMapping(data)
	if err != nil {
		t.Fatal(err)
	}
	return cfg
}

// said is what a server says of cfg's settings: its refusal and its log.
func said(cfg *serverconfig.UtermServerConfig) (log []string, refusal error) {
	var text strings.Builder
	quiet := &slog.HandlerOptions{ReplaceAttr: func(_ []string, a slog.Attr) slog.Attr {
		if a.Key == slog.TimeKey || a.Key == slog.LevelKey {
			return slog.Attr{}
		}
		return a
	}}
	refusal = refuseUnservedSettings(cfg, slog.New(slog.NewTextHandler(&text, quiet)))
	return slices.DeleteFunc(strings.Split(text.String(), "\n"), func(line string) bool { return line == "" }), refusal
}

// The table names every setting that the configuration has, here and in the
// reference, and no other: a new one has to be decided on.
func TestEverySettingIsDecidedOn(t *testing.T) {
	// One of each list, so that its settings are there to be named.
	cfg := configured(t, map[string]any{"graphical_targets": []any{map[string]any{}}})
	here := map[string]bool{}
	eachSetting(reflect.ValueOf(*cfg), reflect.ValueOf(*cfg), "", "", func(name, _ string, _, _ reflect.Value) { here[name] = true })
	decided := slices.Sorted(maps.Keys(settingSupports))
	if known := slices.Sorted(maps.Keys(here)); !slices.Equal(known, decided) {
		t.Errorf("the configuration has\n%v\nthe table\n%v", known, decided)
	}

	raw, err := os.ReadFile("../../provide-uterm-ts/testdata/configschema_golden.json")
	if err != nil {
		t.Fatal(err)
	}
	type field struct {
		Name string
		Item struct{ Name string }
	}
	var schema struct {
		Specs    map[string]map[string]any
		TopLevel map[string]field `json:"top_level_spec"`
	}
	if err := json.Unmarshal(raw, &schema); err != nil {
		t.Fatal(err)
	}
	reference := []string{}
	for name, spec := range schema.TopLevel {
		model := spec.Name + spec.Item.Name // The one or the other, or neither.
		if model == "" {
			reference = append(reference, name)
		}
		for key := range schema.Specs[model] {
			reference = append(reference, name+"."+key)
		}
	}
	slices.Sort(reference)
	if !slices.Equal(reference, decided) {
		t.Errorf("the reference has\n%v\nthe table\n%v", reference, decided)
	}
}

func TestEverySettingHasAReason(t *testing.T) {
	reason := regexp.MustCompile(`^[a-z].{8,}[^.]$`)
	for name, support := range settingSupports {
		if !reason.MatchString(support.reason) {
			t.Errorf("%s: %q", name, support.reason)
		}
	}
}

// otherThanDefault is, for each setting that is refused or warned about, a
// document that sets it.
var otherThanDefault = map[string]map[string]any{
	"auth.upstream_proxy_secret": {"auth": map[string]any{"upstream_proxy_secret": telltale}}, // pragma: allowlist secret
	"auth.require_upstream_proxy_secret": {"auth": map[string]any{
		"require_upstream_proxy_secret": true, "upstream_proxy_secret": telltale}}, // pragma: allowlist secret
	"security.ushell_block_private_addresses": {"security": map[string]any{"ushell_block_private_addresses": true}},
	"tunnel.token_transport":                  {"tunnel": map[string]any{"token_transport": "query"}},
	"governance.external_connectors":          {"governance": map[string]any{"external_connectors": []any{telltale}}},
	"sessions.presence":                       oneSession("presence", true),
	"sessions.auto_transfer_idle_s":           oneSession("auto_transfer_idle_s", 5),
	"sessions.keystroke_queue":                oneSession("keystroke_queue", "replay"),
	"graphical_targets.description":           oneTarget("description", telltale),
	"graphical_targets.is_static":             oneTarget("is_static", true),
}

func oneSession(name string, value any) map[string]any {
	return map[string]any{"sessions": []any{map[string]any{"session_id": "one", name: value}}}
}

func oneTarget(name string, value any) map[string]any {
	return map[string]any{"graphical_targets": []any{map[string]any{"target_id": "one", name: value}}}
}

// A setting that nobody acts on is told about by its name, and never by its value.
func TestASettingWithoutEffectIsTold(t *testing.T) {
	for name, support := range settingSupports {
		document, set := otherThanDefault[name]
		if set == (support.handling == settingApplied) {
			t.Errorf("%s is %s, and is it tried: %t", name, support.handling, set)
		}
		if !set {
			continue
		}
		log, refusal := said(configured(t, document))
		if support.handling == settingRefused {
			want := name + ": the Go server does not implement this setting: " + support.reason
			if refusal == nil || refusal.Error() != want {
				t.Errorf("%s: %v", name, refusal)
			}
			continue
		}
		entry := `""`
		if section, _, _ := strings.Cut(name, "."); section == "sessions" || section == "graphical_targets" {
			entry = "one"
		}
		want := []string{"msg=setting_without_effect name=" + name + ` reason="` + support.reason + `" entry=` + entry}
		if refusal != nil || !slices.Equal(log, want) {
			t.Errorf("%s: %v, %q, want %q", name, refusal, log, want)
		}
	}
}

// The defaults ask for nothing, and neither do settings that are acted on.
func TestAPlainConfigurationIsNoMatter(t *testing.T) {
	for _, document := range []map[string]any{
		{},
		{"tunnel": map[string]any{"token_transport": "cookie", "token_ttl_s": 90}, "session_retention_s": 5},
		oneSession("keystroke_queue", "display"),
		oneTarget("enabled", false),
	} {
		if log, refusal := said(configured(t, document)); refusal != nil || len(log) > 0 {
			t.Errorf("%v: %v, %q", document, refusal, log)
		}
	}
}

// A server does not start with a setting that it must not ignore.
func TestAServerRefusesASettingItDoesNotServe(t *testing.T) {
	bundle, err := buildServerFromConfig(context.Background(), configured(t, otherThanDefault["auth.require_upstream_proxy_secret"]), "")
	if bundle != nil || err == nil || !strings.HasPrefix(err.Error(), "auth.require_upstream_proxy_secret: ") || strings.Contains(err.Error(), telltale) {
		t.Errorf("%v, %v", bundle, err)
	}
}
