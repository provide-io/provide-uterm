//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package serverconfig

import (
	"bytes"
	"encoding/json"
	"fmt"
	"reflect"
	"slices"
	"strings"
	"testing"
)

// schemaRefusal is one error of the reference: where, and what.
type schemaRefusal struct {
	Type, Msg string
	Loc       []any
}

// asToldHere is the refusal as this port words it: under the setting's name,
// unless it names the setting itself.
func (r schemaRefusal) asToldHere(section string) string {
	if msg, names := strings.CutPrefix(r.Msg, "Value error, "); names {
		return msg
	}
	at := section
	for _, step := range r.Loc {
		if index, isIndex := step.(float64); isIndex {
			at += fmt.Sprintf("[%d]", int(index))
		} else {
			at += "." + step.(string)
		}
	}
	msg := r.Msg
	if r.Type == "path_type" { // It names a Python class.
		msg = "Input should be a valid string"
	}
	return strings.TrimPrefix(at, ".") + ": " + msg
}

// TestSchemaCorpus replays configschema_golden.json: which values each setting
// takes, what it makes of them, and what is said of the others.
func TestSchemaCorpus(t *testing.T) {
	var corpus struct {
		Cases []struct {
			Model, Name string
			Kwargs      json.RawMessage
			Accepted    map[string]any
			Errors      []schemaRefusal
		}
		TopLevelCases []struct {
			Name     string
			Kwargs   json.RawMessage
			Accepted map[string]any
			Errors   []schemaRefusal
		} `json:"top_level_cases"`
	}
	readCorpus(t, "configschema", &corpus)

	// The section that a model is, by its name in a document.
	sections := map[string]string{"GraphicalTargetConfig": "graphical_targets"}
	config := reflect.TypeFor[UtermServerConfig]()
	for i := range config.NumField() {
		if field := config.Field(i); field.Type.Kind() == reflect.Struct {
			sections[field.Type.Name()] = field.Tag.Get("json")
		}
	}

	// Read with 1 and 1.0 told apart, as TOML does.
	document := func(kwargs json.RawMessage) map[string]any {
		t.Helper()
		var read map[string]any
		decoder := json.NewDecoder(bytes.NewReader(kwargs))
		decoder.UseNumber()
		if err := decoder.Decode(&read); err != nil {
			t.Fatal(err)
		}
		return fromJSONNumbers(t, read).(map[string]any)
	}

	check := func(name, section string, document, accepted map[string]any, errors []schemaRefusal) {
		t.Helper()
		cfg, err := ConfigFromMapping(document)
		if len(errors) > 0 {
			// With more than one, which is told first is not the same: a choice
			// is looked at after the types here.
			want := []string{}
			for _, refusal := range errors {
				want = append(want, refusal.asToldHere(section))
				if refusal.Type == "literal_error" {
					at, _, _ := strings.Cut(want[len(want)-1], ": ")
					want = append(want, at+": Input should be a valid string")
				}
			}
			if err == nil || !slices.Contains(want, err.Error()) {
				t.Errorf("%s: %v, want one of %q", name, err, want)
			}
			return
		}
		if err != nil {
			t.Errorf("%s: %v", name, err)
			return
		}
		read, err := asDocument(cfg)
		if err != nil {
			t.Fatal(err)
		}
		if section != "" {
			if targets, isList := read[section].([]any); isList {
				read = targets[0].(map[string]any)
			} else {
				read = read[section].(map[string]any)
			}
		}
		if sessions, isList := read["sessions"].([]any); isList {
			delete(sessions[0].(map[string]any), "created_at") // Now, and not in the corpus.
		}
		for _, setting := range settingsIn(document, section) {
			if want := accepted[setting]; !reflect.DeepEqual(read[setting], want) {
				t.Errorf("%s: %s is %v, want %v", name, setting, read[setting], want)
			}
		}
	}

	for _, row := range corpus.Cases {
		if row.Model == "GatewayConfig" { // an entry of a list inside a section
			entry := document(row.Kwargs)
			cfg, err := ConfigFromMapping(map[string]any{"auth": map[string]any{"gateways": []any{entry}}})
			if len(row.Errors) > 0 {
				if want := row.Errors[0].asToldHere("auth.gateways[0]"); err == nil || err.Error() != want {
					t.Errorf("%s: %v, want %s", row.Name, err, want)
				}
			} else if gateway := cfg.Auth.Gateways[0]; gateway.ID != row.Accepted["id"] ||
				gateway.PublicKey != row.Accepted["public_key"] || gateway.AllowAdmin != row.Accepted["allow_admin"] {
				t.Errorf("%s: %+v", row.Name, gateway)
			}
			continue
		}
		section, ok := sections[row.Model]
		if !ok {
			t.Fatalf("no section is a %s", row.Model)
		}
		var value any = document(row.Kwargs)
		at := section
		if section == "graphical_targets" {
			value, at = []any{value}, "graphical_targets[0]"
		}
		if len(row.Errors) > 0 {
			check(row.Model+", "+row.Name, at, map[string]any{section: value}, nil, row.Errors)
		} else {
			check(row.Model+", "+row.Name, section, map[string]any{section: value}, row.Accepted, nil)
		}
	}
	for _, row := range corpus.TopLevelCases {
		if row.Name == "a section given a scalar" || row.Name == "a section given null" {
			// config_from_mapping refuses these before the model sees them.
			if _, err := ConfigFromMapping(document(row.Kwargs)); err == nil || !strings.HasPrefix(err.Error(), "[auth] must be a table (got ") {
				t.Errorf("%s: %v", row.Name, err)
			}
			continue
		}
		check(row.Name, "", document(row.Kwargs), row.Accepted, row.Errors)
	}
	if len(corpus.Cases) < 150 || len(corpus.TopLevelCases) < 25 {
		t.Errorf("only %d and %d rows", len(corpus.Cases), len(corpus.TopLevelCases))
	}
}

// settingsIn are the settings that a document makes in section, or at its top.
func settingsIn(document map[string]any, section string) []string {
	if section != "" {
		if targets, isList := document[section].([]any); isList {
			document = targets[0].(map[string]any)
		} else {
			document = document[section].(map[string]any)
		}
	}
	names := []string{}
	for name := range document {
		names = append(names, name)
	}
	return names
}
