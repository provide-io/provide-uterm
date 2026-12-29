//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package gatewaylogin

import (
	"encoding/json"
	"os"
	"testing"

	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/serverauth"
	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/serverconfig"
	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/sharedcorpus"
)

func readCorpus(t *testing.T, name string, into any) {
	t.Helper()
	raw, err := os.ReadFile(sharedcorpus.Path(t, name+"_golden.json"))
	if err == nil {
		err = json.Unmarshal(raw, into)
	}
	if err != nil {
		t.Fatal(err)
	}
}

// Whether a server with these gateways starts. What the scenarios of the corpus say is
// replayed on a whole server, in package server.
func TestStartupCorpus(t *testing.T) {
	var corpus struct {
		Startup []struct {
			Name   string
			Config map[string]any
			Moved  bool
			Error  *string
		}
	}
	readCorpus(t, "gatewaylogin", &corpus)
	if len(corpus.Startup) == 0 {
		t.Fatal("no rows")
	}
	for _, row := range corpus.Startup {
		cfg, err := serverconfig.ConfigFromMapping(row.Config)
		if err != nil {
			t.Errorf("%s: %v", row.Name, err)
			continue
		}
		if row.Moved {
			cfg.Server.AssumePublicBaseURL(cfg.Server.PublicBaseURL)
		}
		err = ValidateStartup(cfg)
		if (err == nil) != (row.Error == nil) || err != nil && err.Error() != *row.Error {
			t.Errorf("%s: %v", row.Name, err)
		}
	}
}

func TestSignInsCorpus(t *testing.T) {
	var corpus struct {
		SignIns []struct {
			Name      string
			Principal struct {
				SubjectID         string `json:"subject_id"`
				Scopes            []string
				TunnelShare       bool    `json:"tunnel_share"`
				AdminSessionScope *string `json:"admin_session_scope"`
				Link              *string
			}
			Ordinary bool
		} `json:"sign_ins"`
	}
	readCorpus(t, "gatewaylogin", &corpus)
	if len(corpus.SignIns) == 0 {
		t.Fatal("no rows")
	}
	for _, row := range corpus.SignIns {
		p := &serverauth.Principal{
			SubjectID: row.Principal.SubjectID, Scopes: serverauth.NewSet(row.Principal.Scopes...),
			TunnelShare: row.Principal.TunnelShare, AdminSessionScope: row.Principal.AdminSessionScope,
		}
		if row.Principal.Link != nil {
			p.Link = &serverauth.Principal{SubjectID: *row.Principal.Link}
		}
		if IsOrdinarySignIn(p) != row.Ordinary {
			t.Errorf("%s: ordinary is not %t", row.Name, row.Ordinary)
		}
	}
}
