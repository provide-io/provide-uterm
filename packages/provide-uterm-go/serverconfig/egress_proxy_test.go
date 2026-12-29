//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package serverconfig

import (
	"bytes"
	"encoding/json"
	"fmt"
	"log/slog"
	"os"
	"reflect"
	"strings"
	"testing"

	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/sharedcorpus"
)

func readCorpus(t *testing.T, name string, into any) {
	t.Helper()
	raw, err := os.ReadFile(sharedcorpus.Path(t, name+"_golden.json"))
	if err != nil {
		t.Fatal(err)
	}
	if err := json.Unmarshal(raw, into); err != nil {
		t.Fatal(err)
	}
}

// asDocument is a part of a configuration as a document has it.
func asDocument(part any) (document map[string]any, err error) {
	raw, err := json.Marshal(part)
	if err == nil {
		err = json.Unmarshal(raw, &document)
	}
	return document, err
}

// TestEgressProxyURLCorpus replays the rows of configschema_golden.json that set
// security.egress_proxy_url: which values name a proxy, what is said of the
// others, and how one is shown.
func TestEgressProxyURLCorpus(t *testing.T) {
	var corpus struct {
		Cases []struct {
			Model    string
			Name     string
			Kwargs   map[string]any
			Accepted map[string]any
			Errors   []struct{ Type, Msg string }
		}
	}
	readCorpus(t, "configschema", &corpus)
	replayed := 0
	for _, row := range corpus.Cases {
		value, sets := row.Kwargs["egress_proxy_url"]
		if row.Model != "SecurityConfig" || !sets {
			continue
		}
		replayed++
		cfg, err := ConfigFromMapping(map[string]any{"security": row.Kwargs})
		if len(row.Errors) > 0 {
			want, isValue := strings.CutPrefix(row.Errors[0].Msg, "Value error, ")
			if !isValue {
				want = "security.egress_proxy_url: " + want
			}
			if err == nil || err.Error() != want {
				t.Errorf("%s: %v, want %q", row.Name, err, want)
			}
			continue
		}
		if err != nil {
			t.Errorf("%s: %v", row.Name, err)
			continue
		}
		if string(*cfg.Security.EgressProxyURL) != value {
			t.Errorf("%s: read as %q", row.Name, string(*cfg.Security.EgressProxyURL))
		}
		shown, err := asDocument(cfg.Security)
		if err != nil || !reflect.DeepEqual(shown, row.Accepted) {
			t.Errorf("%s: shown as %v (%v), want %v", row.Name, shown, err, row.Accepted)
		}
		if strings.Contains(fmt.Sprint(value), "hunter2") {
			var log bytes.Buffer
			slog.New(slog.NewTextHandler(&log, nil)).Info("proxy", "url", *cfg.Security.EgressProxyURL)
			proxy := *cfg.Security.EgressProxyURL
			for _, printed := range []string{
				log.String(), fmt.Sprintf("%v", proxy), fmt.Sprintf("%#v", proxy), fmt.Sprintf("%+v", cfg.Security),
			} {
				if strings.Contains(printed, "hunter2") {
					t.Errorf("%s: printed as %s", row.Name, printed)
				}
			}
		}
	}
	if replayed == 0 {
		t.Fatal("the corpus has no egress proxy")
	}
}

// TestSecurityDefaultsCorpus compares the [security] defaults with those of
// serverdefaults_golden.json.
func TestSecurityDefaultsCorpus(t *testing.T) {
	var corpus struct{ Config map[string]map[string]any }
	raw, err := os.ReadFile(sharedcorpus.Path(t, "serverdefaults_golden.json"))
	if err != nil {
		t.Fatal(err)
	}
	// The top-level scalars do not decode as tables, which is no error here.
	_ = json.Unmarshal(raw, &corpus)
	want := corpus.Config["security"]
	got, err := asDocument(DefaultServerConfig().Security)
	if err != nil || len(want) == 0 || !reflect.DeepEqual(got, want) {
		t.Errorf("%v (%v), want %v", got, err, want)
	}
}
