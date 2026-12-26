//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package server

import (
	"encoding/hex"
	"net/http/httptest"
	"strings"
	"testing"
)

// TestUnreadableBodiesCorpus replays those of requestbodies_golden.json that name what
// they are given wrong, at every route: nothing is done for them. What the routes do with
// a body that they can read is replayed in package cli, where a whole server runs.
func TestUnreadableBodiesCorpus(t *testing.T) {
	var bodies []struct {
		Name       string
		Body, Type *string
	}
	decodeCorpus(t, "requestbodies", "bodies", &bodies)
	var routes []struct {
		Method, Path string
		Statuses     []int
		Details      []*string
	}
	decodeCorpus(t, "requestbodies", "routes", &routes)
	// A server of its own hears each: there is a limit on how many hijacks are asked for.
	fresh := func() (*testServer, *strings.Replacer) {
		ts := profileServer(t)
		ts.srv.deps.Webhooks = &fakeWebhooks{}
		ts.setupWorker(t, "s1")
		made := func(path, body, key string) string {
			id, _ := decode(t, ts.do("POST", path, body, adminHeaders()).Body.Bytes())[key].(string)
			return id
		}
		return ts, strings.NewReplacer(
			"{profile}", made("/api/profiles", `{"name": "p"}`, "profile_id"),
			"{group}", made("/api/fanout/groups", `{"name": "g"}`, "group_id"),
			"{lease}", acquireLease(t, ts, "s1", adminHeaders()),
		)
	}
	for _, route := range routes {
		if strings.HasPrefix(route.Path, "/api/graphical-targets") || strings.HasPrefix(route.Path, "/api/keys") {
			continue // which this server does not have
		}
		for i, body := range bodies {
			if route.Statuses[i] < 400 || body.Name == "an empty object" {
				continue
			}
			ts, places := fresh()
			sent := []byte(`{"a": 1}`) // of a type that is no JSON
			if body.Body == nil {
				sent = nil
			} else if *body.Body != "@good" {
				sent, _ = hex.DecodeString(*body.Body)
			}
			r := httptest.NewRequest(route.Method, places.Replace(route.Path), strings.NewReader(string(sent)))
			for name, value := range adminHeaders() {
				r.Header.Set(name, value)
			}
			if body.Type != nil {
				r.Header.Set("Content-Type", *body.Type)
			}
			answer := httptest.NewRecorder()
			ts.srv.Handler().ServeHTTP(answer, r)
			if answer.Code != route.Statuses[i] ||
				route.Details[i] != nil && decode(t, answer.Body.Bytes())["detail"] != *route.Details[i] {
				t.Errorf("%s %s, %s: %d %s, want %d", route.Method, route.Path, body.Name,
					answer.Code, answer.Body, route.Statuses[i])
			}
		}
	}
	ts, places := fresh()
	if rec := ts.do("POST", places.Replace("/worker/s1/hijack/{lease}/send"), `{}`, adminHeaders()); rec.Code != 422 {
		t.Errorf("a send of no keys: %d %s", rec.Code, rec.Body)
	}
}
