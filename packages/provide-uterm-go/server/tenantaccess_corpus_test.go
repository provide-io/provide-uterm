//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package server

import (
	"context"
	"encoding/json"
	"maps"
	"net/http"
	"net/http/httptest"
	"reflect"
	"regexp"
	"slices"
	"strings"
	"testing"
	"time"

	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/capturestate"
	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/serverconfig"
	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/tunnel"
)

// These replay tenantaccess_golden.json: a session belongs to a tenant, and so do
// profiles, approvals, fan-out groups and leases. What needs the real registry,
// § makes and previous, is replayed on the whole server, in cli.

const (
	leaseNobodyHas = "00000000-0000-0000-0000-000000000000"
	nowhere        = "nowhere"
	// stranger is an admin of another tenant than the corpus' sessions are of.
	stranger = "boss of globex"
)

type tenantSession struct {
	ID         string `json:"session_id"`
	Owner      *string
	TenantID   *string `json:"tenant_id"`
	Visibility string
}

func tenantSessions(t *testing.T) []tenantSession {
	t.Helper()
	var sessions []tenantSession
	decodeCorpus(t, "tenantaccess", "sessions", &sessions)
	return sessions
}

// tenantPeople are the headers of the corpus' people, by name.
func tenantPeople(t *testing.T) map[string]map[string]string {
	t.Helper()
	var people map[string]struct {
		Subject, Role string
		Tenant        *string
	}
	decodeCorpus(t, "tenantaccess", "people", &people)
	headers := map[string]map[string]string{}
	for name, who := range people {
		headers[name] = as(who.Subject, who.Role)
		if who.Tenant != nil {
			headers[name]["X-Tenant"] = *who.Tenant
		}
	}
	if len(headers) == 0 {
		t.Fatal("nobody is there")
	}
	return headers
}

// asking are those of the people who ask at every door, in one order.
func asking(people map[string]map[string]string) []string {
	return slices.DeleteFunc(slices.Sorted(maps.Keys(people)), func(name string) bool { return strings.HasPrefix(name, "ann ") })
}

// tenantServer has the corpus' sessions, and each of them has the tokens of a tunnel.
func tenantServer(t *testing.T, opt func(*serverconfig.UtermServerConfig, *Deps)) *testServer {
	t.Helper()
	ts := newTestServer(t, func(cfg *serverconfig.UtermServerConfig, deps *Deps) {
		cfg.Recording.Directory = t.TempDir()
		deps.Profiles = serverconfig.NewFileProfileStore(t.TempDir())
		if opt != nil {
			opt(cfg, deps)
		}
	})
	for _, one := range tenantSessions(t) {
		ts.reg.add(one.ID, "", one.Visibility)
		ts.reg.defs[one.ID].Owner, ts.reg.statuses[one.ID].Owner = one.Owner, one.Owner
		ts.reg.inTenant(one.ID, one.TenantID)
		ts.srv.deps.TunnelStore.PutToken(one.ID, tunnel.TokenRecord{ShareTokenHash: tunnel.HashToken("share"), ExpiresAt: farFuture})
	}
	return ts
}

// answered is an answer, without the id that was asked for.
type answered struct {
	status int
	body   string
}

func (ts *testServer) answered(method, path string, body json.RawMessage, id string, who map[string]string) answered {
	text := string(body)
	if text == "null" {
		text = ""
	}
	r := httptest.NewRequest(method, path, strings.NewReader(text))
	r.Header.Set("Content-Type", "application/json")
	// A stream has begun by then, and ends with this.
	ctx, cancel := context.WithTimeout(context.Background(), 100*time.Millisecond)
	defer cancel()
	for name, value := range who {
		r.Header.Set(name, value)
	}
	rec := httptest.NewRecorder()
	ts.srv.Handler().ServeHTTP(rec, r.WithContext(ctx))
	return answered{rec.Code, strings.ReplaceAll(rec.Body.String(), id, "*")}
}

// said is an answer as the corpus has it, beside the one for what is not there.
func (a answered) said(unknown answered) any {
	if a == unknown {
		return "not there"
	}
	if a.status == http.StatusForbidden {
		return "refused"
	}
	return float64(a.status)
}

// letIn is whether somebody is let in, whom another state of the server may give
// another status than the reference's gives.
func letIn(said any) any {
	if _, number := said.(float64); number {
		return "let in"
	}
	return said
}

func TestTenantDoorsCorpus(t *testing.T) {
	var doors []struct {
		Method, Path string
		Body         json.RawMessage
		Unknown      struct {
			Status int
			Body   any
		}
		Answers map[string]map[string]any
	}
	decodeCorpus(t, "tenantaccess", "doors", &doors)
	people, sessions := tenantPeople(t), tenantSessions(t)
	session := regexp.MustCompile(`\{(session_id|worker_id|tunnel_id)\}`)
	for _, name := range asking(people) {
		ts := tenantServer(t, nil)
		for _, door := range doors {
			at := strings.NewReplacer("{hijack_id}", leaseNobodyHas, "{webhook_id}", "hook-1").Replace(door.Path)
			ask := func(id, name string) answered {
				return ts.answered(door.Method, session.ReplaceAllString(at, id), door.Body, id, people[name])
			}
			unknown := ask(nowhere, stranger)
			var body any
			_ = json.Unmarshal([]byte(unknown.body), &body)
			if unknown.status != door.Unknown.Status || !reflect.DeepEqual(body, door.Unknown.Body) {
				t.Errorf("%s %s for no session: %+v, want %+v", door.Method, door.Path, unknown, door.Unknown)
			}
			for _, one := range sessions {
				got := ask(one.ID, name).said(unknown)
				if door.Path == "/api/tunnels/{tunnel_id}/tokens" {
					// The answer is the same either way: what became of the tokens is not.
					if _, still := ts.srv.deps.TunnelStore.GetToken(one.ID); !still {
						got = float64(http.StatusOK)
					}
				}
				if want := door.Answers[one.ID][name]; letIn(got) != letIn(want) {
					t.Errorf("%s: %s %s for %s: %v, want %v", name, door.Method, door.Path, one.ID, got, want)
				}
			}
		}
	}
}

func TestTenantListsCorpus(t *testing.T) {
	var lists map[string]struct {
		Listed     []string
		Owners     map[string]*string
		Tenants    map[string]*string
		BulkDelete int `json:"bulk_delete"`
		Deleted    []string
	}
	decodeCorpus(t, "tenantaccess", "lists", &lists)
	for name, who := range tenantPeople(t) {
		want, there := lists[name]
		if !there {
			continue
		}
		ts := tenantServer(t, nil)
		var records []struct {
			ID       string `json:"session_id"`
			Owner    *string
			TenantID *string `json:"tenant_id"`
		}
		_ = json.Unmarshal(ts.do("GET", "/api/sessions", "", who).Body.Bytes(), &records)
		listed, owners, tenants := []string{}, map[string]*string{}, map[string]*string{}
		for _, one := range records {
			listed = append(listed, one.ID)
			owners[one.ID], tenants[one.ID] = one.Owner, one.TenantID
			single := decode(t, ts.do("GET", "/api/sessions/"+one.ID, "", who).Body.Bytes())
			if owner, _ := single["owner"].(string); (one.Owner != nil) != (single["owner"] != nil) || one.Owner != nil && owner != *one.Owner {
				t.Errorf("%s: %s is %v's in the list and %v's by itself", name, one.ID, one.Owner, single["owner"])
			}
			if tenant, _ := single["tenant_id"].(string); (one.TenantID != nil) != (single["tenant_id"] != nil) || one.TenantID != nil && tenant != *one.TenantID {
				t.Errorf("%s: %s is of %v in the list and of %v by itself", name, one.ID, one.TenantID, single["tenant_id"])
			}
		}
		slices.Sort(listed)
		if !reflect.DeepEqual(listed, want.Listed) || !reflect.DeepEqual(owners, want.Owners) || !reflect.DeepEqual(tenants, want.Tenants) {
			t.Errorf("%s: lists %v of %v in %v, want %v of %v in %v",
				name, listed, owners, tenants, want.Listed, want.Owners, want.Tenants)
		}
		status := ts.do("DELETE", "/api/sessions", `{"filter":{}}`, who).Code
		deleted := append([]string{}, ts.reg.deleted...)
		slices.Sort(deleted)
		if status != want.BulkDelete || !reflect.DeepEqual(deleted, want.Deleted) {
			t.Errorf("%s: a bulk delete is %d of %v, want %d of %v", name, status, deleted, want.BulkDelete, want.Deleted)
		}
	}
}

func TestTenantProfilesCorpus(t *testing.T) {
	var rows []struct {
		Visibility string
		Listed     map[string]bool
		Answers    map[string]map[string]any
	}
	decodeCorpus(t, "tenantaccess", "profiles", &rows)
	people := tenantPeople(t)
	const at = "/api/profiles/{profile_id}"
	for _, row := range rows {
		for name, want := range row.Listed {
			ts := tenantServer(t, nil)
			profile := `{"name":"p","connector_type":"ssh","host":"192.0.2.1","visibility":"` + row.Visibility + `"}`
			made := ts.do("POST", "/api/profiles", profile, people["alice of acme"])
			id, _ := decode(t, made.Body.Bytes())["profile_id"].(string)
			if listed := strings.Contains(ts.do("GET", "/api/profiles", "", people[name]).Body.String(), id); id == "" || listed != want {
				t.Errorf("%s: lists the %s one (%q): %v, want %v", name, row.Visibility, id, listed, want)
			}
			for _, door := range []struct{ method, path, body string }{
				{"GET", at, ""}, {"PUT", at, `{"name":"renamed"}`}, {"POST", at + "/connect", "{}"}, {"DELETE", at, ""},
			} {
				ask := func(id string) answered {
					return ts.answered(door.method, strings.ReplaceAll(door.path, "{profile_id}", id), json.RawMessage(door.body), id, people[name])
				}
				got := ask(id).said(ask("profile-0"))
				if want := row.Answers[door.method+" "+door.path][name]; got != want {
					t.Errorf("%s: %s of the %s one: %v, want %v", name, door.method, row.Visibility, got, want)
				}
			}
		}
	}
}

func TestTenantPreviousCorpus(t *testing.T) {
	var corpus struct {
		Ended  []tenantSession
		People map[string]struct {
			Listed  []string
			Answers map[string]map[string]any
		}
	}
	decodeCorpus(t, "tenantaccess", "previous", &corpus)
	people := tenantPeople(t)
	if len(corpus.Ended) == 0 || len(corpus.People) == 0 {
		t.Fatal("no rows")
	}
	const path = "/api/previous-sessions"
	for name, want := range corpus.People {
		store, _ := previousStoreIn(t, false, 7)
		screen := "bye"
		for number, one := range corpus.Ended {
			definition := previousDefinition(one.ID, *one.Owner, one.Visibility)
			definition.TenantID = one.TenantID
			store.EndRecord(&capturestate.Record{
				Definition: definition, RecordingInstance: "i", Screen: &screen, Cols: 90, Rows: 30, Scrollback: []string{"one"},
				SavedAt: float64(time.Now().Unix() - int64(number)),
			})
		}
		ts := newTestServer(t, func(cfg *serverconfig.UtermServerConfig, deps *Deps) {
			cfg.SessionPersistence.PreviousKeepDays = 7
			deps.CaptureState = store
		})
		ids := listed(t, ts, people[name])
		slices.Sort(ids)
		if !slices.Equal(ids, want.Listed) {
			t.Errorf("%s lists %v, want %v", name, ids, want.Listed)
		}
		for method, body := range map[string]string{"GET": "null", "PATCH": `{"visibility":"public"}`} {
			ask := func(id string) answered {
				return ts.answered(method, path+"/"+id, json.RawMessage(body), id, people[name])
			}
			unknown := ask(nowhere)
			for _, one := range slices.Backward(corpus.Ended) {
				if got := ask(one.ID).said(unknown); got != want.Answers[method][one.ID] {
					t.Errorf("%s: %s of %s: %v, want %v", name, method, one.ID, got, want.Answers[method][one.ID])
				}
			}
		}
	}
}

// Nobody says which tenant something is of. What it is of then is replayed in cli.
func TestTenantIsNeverSaidByWhoeverMakesIt(t *testing.T) {
	var makes []struct {
		Method, Path string
		Body         map[string]any
		Refused      struct {
			Status int
			Body   map[string]any
		}
	}
	decodeCorpus(t, "tenantaccess", "makes", &makes)
	alice := tenantPeople(t)["alice of acme"]
	for _, row := range makes {
		if row.Path == "/api/pam-events" {
			continue // this port has no such route yet
		}
		ts := tenantServer(t, nil)
		made := ts.do("POST", "/api/profiles", `{"name":"p","connector_type":"ssh","host":"192.0.2.1"}`, alice)
		id, _ := decode(t, made.Body.Bytes())["profile_id"].(string)
		row.Body["tenant_id"] = "acme"
		body, _ := json.Marshal(row.Body)
		refused := ts.do(row.Method, strings.ReplaceAll(row.Path, "{profile_id}", id), string(body), alice)
		if refused.Code != row.Refused.Status || !reflect.DeepEqual(decode(t, refused.Body.Bytes()), row.Refused.Body) {
			t.Errorf("%s %s: %d %s", row.Method, row.Path, refused.Code, refused.Body)
		}
	}
}
