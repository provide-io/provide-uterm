//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package server

import (
	"encoding/json"
	"os"
	"path/filepath"
	"reflect"
	"strings"
	"testing"

	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/serverconfig"
)

// TestPagesCorpus replays pages_golden.json § pages: every page of the web interface, for
// every kind of build. The two ports space the JSON in it differently, and write a quote as
// other digits.
func TestPagesCorpus(t *testing.T) {
	var rows []struct {
		Kind, Title, HTML string
		UI                map[string]any
		Gateway           bool
		Vite, Vanilla     json.RawMessage
	}
	decodeCorpus(t, "pages", "pages", &rows)
	apart := func(page string) (string, map[string]any) {
		const begins = "<script type='application/json' id='app-bootstrap'>"
		before, rest, found := strings.Cut(page, begins)
		data, after, closed := strings.Cut(rest, "</script>")
		if !found || !closed {
			return page, nil
		}
		return before + begins + "</script>" + after, decode(t, []byte(data))
	}
	for _, row := range rows {
		cfg, err := serverconfig.ConfigFromMapping(map[string]any{"ui": row.UI})
		if err != nil {
			t.Fatal(err)
		}
		dir := t.TempDir()
		for name, manifest := range map[string]json.RawMessage{"vite-manifest.json": row.Vite, "vanilla-manifest.json": row.Vanilla} {
			if string(manifest) != "null" {
				if err := os.WriteFile(filepath.Join(dir, name), manifest, 0o600); err != nil {
					t.Fatal(err)
				}
			}
		}
		ui, app, assets, cdn := newUIManifests(dir), cfg.UI.PagesPrefix(), cfg.UI.AssetsPath, cdnFromUI(cfg.UI)
		const session = "s-1"
		var got string
		switch row.Kind {
		case "dashboard":
			got = ui.operatorDashboardHTML(row.Title, app, assets, row.Gateway, cdn)
		case "connect":
			got = ui.connectPageHTML(row.Title, assets, app, cdn)
		case "session", "operator":
			got = ui.sessionPageHTML(row.Title, assets, session, row.Kind == "operator", app, nil, cdn)
		case "replay":
			got = ui.replayPageHTML(row.Title, assets, session, app, nil, cdn)
		case "inspect":
			got = ui.inspectPageHTML(row.Title, assets, session, app, nil, cdn)
		case "ssh-keys":
			got = ui.sshKeysPageHTML(row.Title, assets, app)
		}
		got = strings.NewReplacer("&#39;", "&#x27;", "&#34;", "&quot;").Replace(got)
		gotPage, gotData := apart(got)
		wantPage, wantData := apart(row.HTML)
		if gotPage != wantPage || !reflect.DeepEqual(gotData, wantData) {
			t.Errorf("%s with %v:\n%s\nwant\n%s\n%v\nwant %v", row.Kind, row.UI, gotPage, wantPage, gotData, wantData)
		}
	}
}
