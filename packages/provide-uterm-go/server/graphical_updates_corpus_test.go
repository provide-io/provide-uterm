//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package server

import (
	"encoding/json"
	"maps"
	"net/http"
	"reflect"
	"testing"

	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/graphical"
)

// TestGraphicalUpdatesCorpus replays graphicaltargets_golden § updates: an update says
// what becomes of the secrets that no answer shows, or it is refused.
func TestGraphicalUpdatesCorpus(t *testing.T) {
	var corpus struct {
		Target map[string]any
		Cases  []struct {
			Created, Body map[string]any
			Status        int
			Detail        map[string]any
			Stored        map[string]*string
		}
	}
	decodeCorpus(t, "graphicaltargets", "updates", &corpus)
	if len(corpus.Cases) == 0 {
		t.Fatal("there are no rows")
	}
	ts := attachTestServer(t)
	scope, _ := graphical.ScopeForTenant("acme")
	send := func(method, path string, more map[string]any) (int, map[string]any) {
		body := maps.Clone(corpus.Target)
		maps.Copy(body, more)
		text, _ := json.Marshal(body)
		rec := ts.do(method, "/api/graphical-targets"+path, string(text), tenantHeaders("operator", "acme"))
		return rec.Code, decode(t, rec.Body.Bytes())
	}
	for _, row := range corpus.Cases {
		status, made := send(http.MethodPost, "", row.Created)
		id, _ := made["target_id"].(string)
		if status != http.StatusCreated || id == "" {
			t.Fatalf("%d %v", status, made)
		}
		status, said := send(http.MethodPut, "/"+id, row.Body)
		detail, _ := said["detail"].(map[string]any)
		if status != row.Status || !reflect.DeepEqual(detail, row.Detail) {
			t.Errorf("%v, then %v: %d %v", row.Created, row.Body, status, said)
		}
		target, err := ts.srv.deps.GraphicalTargets.Get(scope, id)
		if err != nil || target == nil {
			t.Fatal(target, err)
		}
		stored := map[string]*string{
			"secret": target.Secret, "ca_secret_ref": target.CaSecretRef,
			"client_cert_secret_ref": target.ClientCertSecretRef, "client_key_secret_ref": target.ClientKeySecretRef,
		}
		if !reflect.DeepEqual(stored, row.Stored) {
			t.Errorf("%v, then %v: another secret is stored", row.Created, row.Body)
		}
	}
}
