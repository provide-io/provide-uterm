//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package server

import (
	"net/http"
	"strings"
	"testing"

	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/serverauth"
	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/serverconfig"
)

// oneProfile is a store with a profile of a kind that no real one takes.
type oneProfile struct {
	ProfileStore
	kind string
}

func (o oneProfile) GetProfile(id string) (*serverconfig.ConnectionProfile, error) {
	return &serverconfig.ConnectionProfile{ProfileID: id, Owner: "op1", Name: "p", ConnectorType: o.kind, Visibility: "shared"}, nil
}

func (o oneProfile) UpdateProfile(id string, _ map[string]any) (*serverconfig.ConnectionProfile, error) {
	return o.GetProfile(id)
}

func (o oneProfile) CreateProfile(p serverconfig.ConnectionProfile) (*serverconfig.ConnectionProfile, error) {
	return &p, nil
}

// lenient is a policy engine that takes everybody for an admin.
type lenient struct {
	serverauth.LocalAuthorizationProvider
}

func (lenient) IsAdmin(*serverauth.Principal) bool { return true }

// A session that reaches the server's own machine is set up by an admin of the whole
// server and by nobody else, at whichever door; nothing else about it is different.
func TestWhoMayRunProgramsOnTheServer(t *testing.T) {
	const refusal = `{"detail":"only an admin of the server may run programs on it"}`
	confined := adminHeaders()
	confined["X-Admin-Session-Scope"] = "s1"
	callers := map[string]struct {
		headers map[string]string
		may     bool
	}{
		"an admin":                {adminHeaders(), true},
		"an operator":             {operatorHeaders(), false},
		"an admin of one session": {confined, false},
	}
	doors := []struct{ name, method, path, body string }{
		{"create", "POST", "/api/sessions", `{"session_id":"new","connector_type":"KIND","connector_config":7}`},
		{"create, wide", "POST", "/api/sessions", `{"session_id":"new","connector_type":" KIND "}`},
		{"quick connect", "POST", "/api/connect", `{"connector_type":"KIND","command":"/bin/sh"}`},
		{"change the config", "PATCH", "/api/sessions/s1", `{"connector_config":{"command":"/bin/sh"}}`},
		{"make a profile", "POST", "/api/profiles", `{"name":"p","connector_type":"KIND","port":"x"}`},
		{"change a profile", "PUT", "/api/profiles/p1", `{"name":"q","port":"x"}`},
		{"connect from a profile", "POST", "/api/profiles/p1/connect", `{}`},
	}
	for _, engine := range []serverauth.AuthorizationProvider{serverauth.LocalAuthorizationProvider{}, lenient{}} {
		for _, kind := range []string{"pty", "pty_capture", "shell"} {
			ts := newTestServer(t, func(_ *serverconfig.UtermServerConfig, deps *Deps) {
				deps.Profiles = oneProfile{kind: kind}
				deps.Authz = serverauth.NewAuthorizationServiceWith(engine)
			})
			ts.reg.add("s1", "op1", "public")
			ts.reg.defs["s1"].ConnectorType = kind
			for who, caller := range callers {
				for _, door := range doors {
					before := len(ts.reg.created) + len(ts.reg.updates)
					rec := ts.do(door.method, door.path, strings.ReplaceAll(door.body, "KIND", kind), caller.headers)
					switch refused := strings.TrimSpace(rec.Body.String()) == refusal; {
					case kind == "shell" || caller.may:
						if refused || who != "an admin of one session" && rec.Code == http.StatusForbidden {
							t.Errorf("%s, %s of %s: %d %s", who, door.name, kind, rec.Code, rec.Body)
						}
					case rec.Code != http.StatusForbidden || who == "an operator" && !refused:
						t.Errorf("%s, %s of %s: %d %s", who, door.name, kind, rec.Code, rec.Body)
					}
					if made := len(ts.reg.created) + len(ts.reg.updates); kind != "shell" && !caller.may && made != before {
						t.Errorf("%s, %s of %s: made", who, door.name, kind)
					}
				}
				for _, rest := range []struct{ method, path, body string }{
					{"GET", "/api/sessions/s1", ""}, {"PATCH", "/api/sessions/s1", `{"display_name":"mine"}`},
					{"POST", "/api/sessions/s1/restart", ""},
				} {
					if rec := ts.do(rest.method, rest.path, rest.body, caller.headers); rec.Code != http.StatusOK {
						t.Errorf("%s, %s %s of %s: %d %s", who, rest.method, rest.path, kind, rec.Code, rec.Body)
					}
				}
			}
		}
	}
}
