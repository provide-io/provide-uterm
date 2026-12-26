//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package server

import (
	"encoding/json"
	"reflect"
	"strings"
	"testing"

	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/serverauth"
	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/serverconfig"
	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/sharedcorpus"
)

// settingNamed is the field of a configuration that a document calls name.
func settingNamed(t *testing.T, section reflect.Value, name string) reflect.Value {
	t.Helper()
	for i := range section.NumField() {
		if section.Type().Field(i).Tag.Get("json") == name {
			return section.Field(i)
		}
	}
	t.Fatalf("there is no setting %s", name)
	return reflect.Value{}
}

// TestPostureCorpus replays posture_golden: what each setting means for the security of
// the server.
func TestPostureCorpus(t *testing.T) {
	var corpus struct {
		Postures []struct {
			Name      string
			Overrides map[string]json.RawMessage
			Result    map[string]any
		}
	}
	sharedcorpus.Read(t, "posture", &corpus)
	for _, row := range corpus.Postures {
		config, err := serverconfig.ConfigFromMapping(map[string]any{})
		if err != nil {
			t.Fatal(err)
		}
		for name, value := range row.Overrides {
			setting := reflect.ValueOf(config).Elem()
			for _, part := range strings.Split(name, "__") {
				setting = settingNamed(t, setting, part)
			}
			if err := json.Unmarshal(value, setting.Addr().Interface()); err != nil {
				t.Fatal(err)
			}
		}
		sharedcorpus.Same(t, row.Name, postureOf(config), row.Result)
	}

	// The key that dev_token makes does not hide what was configured.
	config, err := serverconfig.ConfigFromMapping(map[string]any{})
	if err != nil {
		t.Fatal(err)
	}
	t.Setenv("UTERM_DEV_TOKEN_PATH", t.TempDir()+"/token")
	if _, err := serverauth.SetupDevIDP(&config.Auth, serverauth.DevIDPOptions{}); err != nil {
		t.Fatal(err)
	}
	if posture := postureOf(config); config.Auth.Mode != "jwt" || posture.AuthMode != "dev_token" {
		t.Errorf("mode %s, reported %s", config.Auth.Mode, posture.AuthMode)
	}
}
