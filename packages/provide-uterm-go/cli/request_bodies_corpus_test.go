//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package cli

import (
	"encoding/hex"
	"encoding/json"
	"os"
	"strings"
	"testing"
)

// TestRequestBodiesCorpus replays requestbodies_golden.json: what each route that takes
// a body answers to one it can read, and to one it cannot. A server of its own hears each.
func TestRequestBodiesCorpus(t *testing.T) {
	raw, err := os.ReadFile("../../provide-uterm-ts/testdata/requestbodies_golden.json")
	if err != nil {
		t.Fatal(err)
	}
	var corpus struct {
		Bodies []struct {
			Name       string
			Body, Type *string
		}
		Routes []struct {
			Method, Path string
			Good         document
			Statuses     []int
			Details      []*string
		}
	}
	if err := json.Unmarshal(raw, &corpus); err != nil || len(corpus.Bodies) == 0 || len(corpus.Routes) == 0 {
		t.Fatalf("%d bodies, %d routes, %v", len(corpus.Bodies), len(corpus.Routes), err)
	}
	admin := document{"sub": "alice", "roles": "admin", "tenant_id": "acme"}
	// What has to be there before a route can be asked, by its place in the path.
	first := map[string]struct {
		path, key string
		body      document
	}{
		"{profile}": {"/api/profiles", "profile_id", document{"name": "p", "connector_type": "shell"}},
		"{group}":   {"/api/fanout/groups", "group_id", document{"name": "g", "worker_ids": []any{"s1"}}},
		"{target}":  {"/api/graphical-targets", "target_id", document{"display_name": "t", "endpoint": "192.0.2.1:5900"}},
		"{lease}":   {"/worker/s1/hijack/acquire", "hijack_id", document{}},
	}
	config := document{
		"auth": document{"mode": "jwt", "jwt_public_key_pem": proofKey, "jwt_algorithms": []any{"HS256"},
			"worker_bearer_token": proofKey, "api_keys_enabled": true},
		"sessions": []any{document{"session_id": "s1", "connector_type": "shell", "auto_start": false, "tenant_id": "acme"}},
	}
	for _, route := range corpus.Routes {
		for i, body := range corpus.Bodies {
			proof{ask: func(s *provenServer) any {
				_ = s.worker("s1")
				path := route.Path
				for place, made := range first {
					if strings.Contains(path, place) {
						id, _ := s.do(ask{path: made.path, claims: admin, body: made.body}).object[made.key].(string)
						path = strings.Replace(path, place, id, 1)
					}
				}
				var sent []byte
				switch {
				case body.Body == nil:
				case *body.Body == "@good":
					sent, _ = json.Marshal(route.Good)
				default:
					sent, _ = hex.DecodeString(*body.Body)
				}
				header := map[string]string{}
				if body.Type != nil {
					header["Content-Type"] = *body.Type
				}
				got := s.do(ask{method: route.Method, path: path, claims: admin, header: header, body: sent})
				said, _ := got.object["detail"].(string)
				if said == "" {
					said, _ = got.object["error"].(string)
				}
				if got.status != route.Statuses[i] || route.Details[i] != nil && said != *route.Details[i] {
					want := "anything"
					if route.Details[i] != nil {
						want = *route.Details[i]
					}
					t.Errorf("%s %s, %s: %d %.200s, want %d %s", route.Method, route.Path, body.Name,
						got.status, got.body, route.Statuses[i], want)
				}
				return nil
			}}.answer(t, config)
		}
	}
}
