//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package cli

import (
	"math"
	"net/http"
	"strings"
	"testing"

	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/server"
	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/serverauth"
	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/serverconfig"
	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/sharedcorpus"
	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/tunnel"
)

// saysYes is a policy engine to which everybody may do everything.
type saysYes struct {
	serverauth.LocalAuthorizationProvider
}

func (saysYes) CapabilitiesFor(*serverauth.Principal) serverauth.Set { return serverauth.NewSet("*") }
func (saysYes) HasCapability(*serverauth.Principal, string) bool     { return true }
func (saysYes) IsAdmin(*serverauth.Principal) bool                   { return true }
func (saysYes) IsOwner(*serverauth.Principal, *serverconfig.SessionDefinition) bool {
	return true
}
func (saysYes) CanReadSession(*serverauth.Principal, *serverconfig.SessionDefinition) bool {
	return true
}
func (saysYes) CanCreateSession(*serverauth.Principal) bool { return true }
func (saysYes) CanMutateSession(*serverauth.Principal, *serverconfig.SessionDefinition, string) bool {
	return true
}

// TestHostProgramsCorpus replays hostprograms: at which door who may say what runs on the
// server's own machine, with the rules of the server and with an engine that says yes.
func TestHostProgramsCorpus(t *testing.T) {
	type said struct {
		Status int
		Detail string
	}
	var corpus struct {
		Kinds   []string
		Configs map[string]document
		People  map[string]struct {
			Claims document
			Link   bool
		}
		Doors []struct {
			Method, Path  string
			Body          document
			Answers       map[string]map[string]said
			EngineSaysYes map[string]map[string]said `json:"engine_says_yes"`
		}
	}
	sharedcorpus.Read(t, "hostprograms", &corpus)
	var fill func(value any, kind string) any
	fill = func(value any, kind string) any {
		switch value := value.(type) {
		case string:
			if value == "{config}" {
				return corpus.Configs[kind]
			}
			return strings.ReplaceAll(value, "{kind}", kind)
		case document:
			filled := document{}
			for name, one := range value {
				filled[name] = fill(one, kind)
			}
			return filled
		}
		return value
	}
	const link = "the-control-link"
	for _, engine := range []bool{false, true} {
		for _, kind := range corpus.Kinds {
			for name, person := range corpus.People {
				session := "their-" + kind
				proof{seam: func(deps *server.Deps) {
					if engine {
						deps.Authz = serverauth.NewAuthorizationServiceWith(saysYes{})
					}
					deps.TunnelStore.PutToken(session, tunnel.TokenRecord{
						ControlTokenHash: tunnel.HashToken(link), TunnelType: "terminal", ExpiresAt: math.MaxInt32,
					})
				}, ask: func(s *provenServer) any {
					for _, door := range corpus.Doors {
						want := door.Answers
						if engine {
							want = door.EngineSaysYes
						}
						claims := document{}
						for claim, value := range person.Claims {
							if value == "{the session}" {
								value = session
							}
							claims[claim] = value
						}
						a := ask{claims: claims, anonymous: person.Claims == nil, header: map[string]string{}}
						if person.Link {
							a.header["Cookie"] = "uterm_tunnel_" + session + "=" + link
						}
						var body any
						if door.Body != nil {
							body = fill(door.Body, kind)
						}
						got := s.at(door.Method, fill(door.Path, kind).(string), a, body)
						detail, _ := got.object["detail"].(string)
						if got.status != http.StatusUnauthorized && got.status != http.StatusForbidden {
							detail = ""
						}
						if (said{got.status, detail}) != want[kind][name] {
							t.Errorf("engine %t, %s, %s %s %v of %s: %d %.200s, want %+v", engine, name, door.Method, door.Path, door.Body, kind,
								got.status, got.body, want[kind][name])
						}
					}
					return nil
				}}.answer(t, document{"sessions": []any{document{
					"session_id": session, "connector_type": kind, "connector_config": corpus.Configs[kind],
					"auto_start": false, "owner": "alice", "tenant_id": "acme", "visibility": "public",
				}}})
			}
		}
	}
}
