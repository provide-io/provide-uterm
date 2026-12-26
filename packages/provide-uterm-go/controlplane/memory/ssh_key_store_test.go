//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package memory_test

import (
	"context"
	"slices"
	"testing"

	cp "github.com/provide-io/provide-uterm/packages/provide-uterm-go/controlplane"
	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/controlplane/memory"
)

// TestSSHKeyStore is the same for both backends, word for word but for the plane.
func TestSSHKeyStore(t *testing.T) {
	plane := memory.New(cp.Config{Backend: cp.BackendMemory})
	ctx := context.Background()
	within := func(do func(cp.SSHKeyStore)) {
		t.Helper()
		tx, err := plane.Begin(ctx)
		if err != nil {
			t.Fatal(err)
		}
		do(plane.SSHKeyStore(tx))
		if err := tx.Commit(ctx); err != nil {
			t.Fatal(err)
		}
	}
	is := func(want bool) func(bool, error) {
		return func(got bool, err error) {
			t.Helper()
			if got != want || err != nil {
				t.Errorf("%v, %v; want %v", got, err, want)
			}
		}
	}
	are := func(want ...string) func([]cp.SSHKeyRecord, error) {
		return func(got []cp.SSHKeyRecord, err error) {
			t.Helper()
			names := []string{}
			for _, rec := range got {
				names = append(names, rec.Fingerprint)
			}
			if err != nil || !slices.Equal(names, want) {
				t.Errorf("%v, %v; want %v", names, err, want)
			}
		}
	}
	key := func(fingerprint, subject string, tenant cp.NullString, at float64) cp.SSHKeyRecord {
		return cp.SSHKeyRecord{
			Fingerprint: fingerprint, PublicKey: "ssh-ed25519 AAAA", KeyType: "ssh-ed25519", Name: "laptop",
			SubjectID: subject, TenantID: tenant, Role: "operator", CreatedAt: at, CreatedBy: "root", LastSeenAt: at,
			ExpiresAt: cp.Float(99),
		}
	}
	acme := cp.Str("acme")
	mine := key("b", "ada", acme, 1)
	within(func(keys cp.SSHKeyStore) {
		for _, rec := range []cp.SSHKeyRecord{
			key("d", "ada", acme, 2), mine, key("a", "bob", acme, 1), key("c", "ada", cp.NullStr(), 0),
		} {
			is(true)(keys.AddSSHKey(ctx, rec))
		}
		is(false)(keys.AddSSHKey(ctx, key("b", "eve", acme, 3)))
	})
	within(func(keys cp.SSHKeyStore) {
		changed := mine
		changed.Role, changed.LastSeenAt, changed.LastUsedAt, changed.Name = "viewer", 7, cp.Float(8), "not this"
		is(true)(keys.UpdateSSHKey(ctx, changed))
		is(false)(keys.UpdateSSHKey(ctx, key("x", "ada", acme, 1)))
		changed.Name = mine.Name
		if got, err := keys.GetSSHKey(ctx, "b"); err != nil || got == nil || *got != changed {
			t.Errorf("%+v, %v", got, err)
		}
		if got, err := keys.GetSSHKey(ctx, "x"); err != nil || got != nil {
			t.Errorf("%+v, %v", got, err)
		}
		are("a", "b", "d")(keys.ListSSHKeys(ctx, acme, ""))
		are("b", "d")(keys.ListSSHKeys(ctx, acme, "ada"))
		are("c")(keys.ListSSHKeys(ctx, cp.NullStr(), ""))
		are()(keys.ListSSHKeys(ctx, cp.Str(""), ""))
		are("c", "a", "b", "d")(keys.ListEverySSHKey(ctx))
		is(true)(keys.DeleteSSHKey(ctx, "a"))
		is(false)(keys.DeleteSSHKey(ctx, "a"))
		if count, err := keys.CountSSHKeys(ctx); count != 3 || err != nil {
			t.Errorf("%d keys, %v", count, err)
		}
	})
}
