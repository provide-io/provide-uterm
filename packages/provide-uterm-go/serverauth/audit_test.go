//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package serverauth

import (
	"context"
	"fmt"
	"testing"

	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/identity"
)

// Whoever is let in is audited, and whoever presents credentials that are
// refused. Somebody without any is not.
func TestCallersAreAudited(t *testing.T) {
	keys := NewApiKeyStore()
	good, record, err := keys.CreateForTenant("acme", "good", NewSet("viewer"), nil)
	if err != nil {
		t.Fatal(err)
	}
	unscoped, noScope, err := keys.CreateForTenant("acme", "no scope", NewSet("administrator"), nil)
	if err != nil {
		t.Fatal(err)
	}
	flat, noTenant := keys.Create("no tenant", NewSet("admin"), nil)

	jwtMode, headerMode := jwtAuthConfig(), headerAuthConfig()
	jwtMode.APIKeysEnabled = true // pragma: allowlist secret
	headerMode.TrustedProxyIPs = []string{"10.0.0.1"}
	for _, c := range []struct {
		name, header, value string
		source, want        string
	}{
		{"nobody", "", "", "", ""},
		{"a token", "authorization", "Bearer " + makeToken(t, "ada", []string{"admin"}, 600), "", "[auth.success ada  map[]]"},
		{"a key", "x-api-key", good, "", "[auth.success " + record.KeyID + " acme map[method:api_key]]"},
		{"no key at all", "x-api-key", "nonsense", "", "[auth.failure   map[method:api_key]]"},
		{"a key without a tenant", "x-api-key", flat, "", "[auth.failure   map[key_id:" + noTenant.KeyID + " method:api_key reason:missing_or_invalid_tenant]]"},
		{"a key without a role", "x-api-key", unscoped, "", "[auth.failure   map[key_id:" + noScope.KeyID + " method:api_key reason:unrecognized_or_empty_scope]]"},
		{"another proxy", "x-uterm-principal", "ada", "10.0.0.2", "[auth.failure   map[method:header reason:untrusted_source source_ip:10.0.0.2]]"},
		{"the proxy", "x-uterm-principal", "ada", "10.0.0.1", ""},
	} {
		auth := jwtMode
		if c.source != "" {
			auth = headerMode
		}
		idp := NewLocalIdentityProvider(auth, keys, nil)
		var got string
		request := &Request{Headers: map[string]string{c.header: c.value}, SourceIP: c.source}
		if _, err := idp.Authenticate(context.Background(), request); err != nil { // Audit is optional
			t.Fatal(err)
		}
		idp.Audit = func(action, principal string, tenant *string, detail map[string]any) {
			got += fmt.Sprint([]any{action, principal, identity.Text(tenant), detail})
		}
		if _, err := idp.Authenticate(context.Background(), request); err != nil {
			t.Fatal(err)
		}
		if got != c.want {
			t.Errorf("%s: audited %s, want %s", c.name, got, c.want)
		}
	}
	idp := NewLocalIdentityProvider(jwtMode, nil, nil)
	var reason any
	idp.Audit = func(action, _ string, _ *string, detail map[string]any) { reason = action + fmt.Sprint(len(detail)) }
	if _, err := idp.Authenticate(context.Background(), &Request{Headers: map[string]string{"authorization": "Bearer x"}}); err != nil {
		t.Fatal(err)
	}
	if reason != "auth.failure1" {
		t.Errorf("a token nobody signed: %v", reason)
	}
}
