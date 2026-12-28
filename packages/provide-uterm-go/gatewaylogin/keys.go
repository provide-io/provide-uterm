//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

// Package gatewaylogin lets people in who come through an SSH gateway, and out again. The
// design is docs/decisions/ard-ssh-gateway-login.md; the corpus `gatewaylogin` holds every port to
// it. Nothing here knows of HTTP: package server puts it in front of the routes.
package gatewaylogin

import (
	"cmp"
	"context"
	"errors"
	"fmt"
	"slices"
	"strings"
	"sync"

	cp "github.com/provide-io/provide-uterm/packages/provide-uterm-go/controlplane"
	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/identity"
	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/serverauth"
	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/sshkeytext"
)

const (
	// MaxKeysPerSubject and MaxKeys are how many keys one person and one server have.
	MaxKeysPerSubject = 20
	MaxKeys           = 100_000
	// MinKeyLifetimeS and MaxKeyLifetimeS bound a key that an admin gives somebody.
	MinKeyLifetimeS = 60
	MaxKeyLifetimeS = 365 * dayS

	dayS = 86_400
	// A sign-in is written down once in seenEveryS, unless the role is another one.
	seenEveryS = 60
	seenMax    = 10_000

	// Why a key opens nothing.
	unknownKey = "unknown_key"
	expiredKey = "expired_key"
	idleKey    = "idle_key"
)

// ErrKeyTaken is the refusal of a key that is registered. Whose it is, is not said.
var ErrKeyTaken = errors.New("this key is registered already")

// TooManyKeysError says for what there is no room.
type TooManyKeysError struct{ text string }

func (e TooManyKeysError) Error() string { return e.text }

// Roles are the three, the one that may least first.
var Roles = []string{"viewer", "operator", "admin"}

// highestRole is the one role that says most about what roles may do.
func highestRole(roles serverauth.Set) string {
	highest := Roles[0]
	for _, role := range Roles {
		if roles.Has(role) {
			highest = role
		}
	}
	return highest
}

func lowerRole(one, other string) string {
	return Roles[min(slices.Index(Roles, one), slices.Index(Roles, other))]
}

// IsNobodys reports whether subject is no name of a person or a program of its own.
func IsNobodys(subject string) bool {
	return subject == "anonymous" || strings.HasPrefix(subject, "share:") || strings.HasPrefix(subject, "apikey:")
}

// IsOrdinarySignIn reports whether a person stands behind p, with all that they may do:
// not a link, an API key, an admin of one session alone, nor a token that was narrowed.
// What any of them was given must not outlive it as a key.
func IsOrdinarySignIn(p *serverauth.Principal) bool {
	return p.SubjectID != "" && !IsNobodys(p.SubjectID) && !p.IsOnlyALink() && !p.TunnelShare &&
		p.AdminSessionScope == nil && (len(p.Scopes) == 0 || p.Scopes.Has("*"))
}

type seen struct {
	role string
	at   float64
	turn uint64
}

// Keys are the registered keys of one server: a person's own key follows their role and
// is good while they keep signing in; one that an admin gave them is good until it
// expires, and never does more than the admin said. Port of ssh_keys.SshKeys.
type Keys struct {
	plane    cp.Engine
	maxIdleS float64
	clock    func() float64

	// One change at a time, or two that count the same keys would both fit.
	mu   sync.Mutex
	seen map[string]seen
	turn uint64
}

// NewKeys are the keys that plane holds.
func NewKeys(plane cp.Engine, maxIdleDays int, clock func() float64) *Keys {
	return &Keys{plane: plane, maxIdleS: float64(maxIdleDays) * dayS, clock: clock, seen: map[string]seen{}}
}

// within has do work on the store. What it changed is kept if change is set and nothing
// failed. Whoever asked may leave meanwhile; what was begun is ended all the same.
func (k *Keys) within(ctx context.Context, change bool, do func(context.Context, cp.SSHKeyStore) error) error {
	ctx = context.WithoutCancel(ctx)
	k.mu.Lock()
	defer k.mu.Unlock()
	tx, err := k.plane.Begin(ctx)
	if err != nil {
		return err
	}
	if err := do(ctx, k.plane.SSHKeyStore(tx)); err != nil {
		_ = tx.Rollback(ctx)
		return err
	}
	if change {
		return tx.Commit(ctx)
	}
	return tx.Rollback(ctx)
}

// WhyRefused is why the key opens nothing now, "" if it does.
func (k *Keys) WhyRefused(record *cp.SSHKeyRecord) string {
	now := k.clock()
	switch {
	case record == nil:
		return unknownKey
	case record.ExpiresAt.Valid && now >= record.ExpiresAt.Float64:
		return expiredKey
	case !record.ExpiresAt.Valid && now >= record.LastSeenAt+k.maxIdleS:
		return idleKey
	}
	return ""
}

func tenantOf(p *serverauth.Principal) cp.NullString {
	if p.TenantID == nil {
		return cp.NullStr()
	}
	return cp.Str(*p.TenantID)
}

func tenantIn(record *cp.SSHKeyRecord) *string {
	if !record.TenantID.Valid {
		return nil
	}
	return &record.TenantID.String
}

// AddOwn registers key for whoever signed in as p.
func (k *Keys) AddOwn(
	ctx context.Context, p *serverauth.Principal, key sshkeytext.PublicKey, name string,
) (cp.SSHKeyRecord, error) {
	return k.add(ctx, key, cp.SSHKeyRecord{
		Name: name, SubjectID: p.SubjectID, TenantID: tenantOf(p), Role: highestRole(p.Roles), CreatedBy: p.SubjectID,
	})
}

// Owner is whom an admin gives a key to, what it may do and for how long.
type Owner struct {
	SubjectID, Role string
	ExpiresInS      int
}

// AddFor registers key for owner, in the tenant of admin.
func (k *Keys) AddFor(
	ctx context.Context, admin *serverauth.Principal, key sshkeytext.PublicKey, name string, owner Owner,
) (cp.SSHKeyRecord, error) {
	return k.add(ctx, key, cp.SSHKeyRecord{
		Name: name, SubjectID: owner.SubjectID, TenantID: tenantOf(admin), CreatedBy: admin.SubjectID,
		Role:      lowerRole(owner.Role, highestRole(admin.Roles)),
		ExpiresAt: cp.Float(k.clock() + float64(owner.ExpiresInS)),
	})
}

func (k *Keys) add(ctx context.Context, key sshkeytext.PublicKey, record cp.SSHKeyRecord) (cp.SSHKeyRecord, error) {
	now := k.clock()
	record.Fingerprint, record.PublicKey, record.KeyType = key.Fingerprint, key.Text, key.Type
	record.CreatedAt, record.LastSeenAt = now, now
	return record, k.within(ctx, true, func(ctx context.Context, store cp.SSHKeyStore) error {
		taken, err := store.GetSSHKey(ctx, record.Fingerprint)
		own, ownErr := store.ListSSHKeys(ctx, record.TenantID, record.SubjectID)
		all, allErr := store.CountSSHKeys(ctx)
		switch {
		case cmp.Or(err, ownErr, allErr) != nil:
			return cmp.Or(err, ownErr, allErr)
		case taken != nil:
			return ErrKeyTaken
		case len(own) >= MaxKeysPerSubject:
			return TooManyKeysError{fmt.Sprintf("at most %d keys for one person", MaxKeysPerSubject)}
		case all >= MaxKeys:
			return TooManyKeysError{"this server has no room for another key"}
		}
		_, err = store.AddSSHKey(ctx, record)
		return err
	})
}

// ListFor are p's own keys or, asAdmin, all that they answer for: those of their tenant,
// or everybody's.
func (k *Keys) ListFor(ctx context.Context, p *serverauth.Principal, asAdmin bool) (found []cp.SSHKeyRecord, err error) {
	err = k.within(ctx, false, func(ctx context.Context, store cp.SSHKeyStore) (err error) {
		switch {
		case !asAdmin:
			found, err = store.ListSSHKeys(ctx, tenantOf(p), p.SubjectID)
		case p.TenantID == nil:
			found, err = store.ListEverySSHKey(ctx)
		default:
			found, err = store.ListSSHKeys(ctx, tenantOf(p), "")
		}
		return err
	})
	return found, err
}

// Remove removes a key that is p's own or, asAdmin, one that they answer for; nil if there
// is none.
func (k *Keys) Remove(
	ctx context.Context, fingerprint string, p *serverauth.Principal, asAdmin bool,
) (removed *cp.SSHKeyRecord, err error) {
	err = k.within(ctx, true, func(ctx context.Context, store cp.SSHKeyStore) error {
		record, err := store.GetSSHKey(ctx, fingerprint)
		if err != nil || record == nil {
			return err
		}
		own := record.TenantID == tenantOf(p) && record.SubjectID == p.SubjectID
		if !own && (!asAdmin || p.TenantID != nil && record.TenantID != tenantOf(p)) {
			return nil
		}
		removed = record
		_, err = store.DeleteSSHKey(ctx, fingerprint)
		return err
	})
	return removed, err
}

// lookUp is the key, and why it opens nothing if so. With use it is written down that it
// was used.
func (k *Keys) lookUp(ctx context.Context, fingerprint string, use bool) (record *cp.SSHKeyRecord, refused string, err error) {
	err = k.within(ctx, use, func(ctx context.Context, store cp.SSHKeyStore) (err error) {
		if record, err = store.GetSSHKey(ctx, fingerprint); err != nil {
			return err
		}
		if refused = k.WhyRefused(record); use && refused == "" {
			record.LastUsedAt = cp.Float(k.clock())
			_, err = store.UpdateSSHKey(ctx, *record)
		}
		return err
	})
	return record, refused, err
}

func (k *Keys) lookUpAll(ctx context.Context, fingerprints []string) (map[string]*cp.SSHKeyRecord, error) {
	records := make(map[string]*cp.SSHKeyRecord, len(fingerprints))
	return records, k.within(ctx, false, func(ctx context.Context, store cp.SSHKeyStore) error {
		for _, fingerprint := range fingerprints {
			record, err := store.GetSSHKey(ctx, fingerprint)
			if err != nil {
				return err
			}
			records[fingerprint] = record
		}
		return nil
	})
}

// SignedIn lets the keys of p follow the person. A key that an admin gave somebody is only
// ever lowered to their role: it says what the admin allowed, and the person's rise does
// not widen it.
func (k *Keys) SignedIn(ctx context.Context, p *serverauth.Principal) error {
	if !IsOrdinarySignIn(p) {
		return nil
	}
	who, role, now := identity.In(p.TenantID, p.SubjectID), highestRole(p.Roles), k.clock()
	k.mu.Lock()
	last, known := k.seen[who]
	k.mu.Unlock()
	if known && last.role == role && now < last.at+seenEveryS {
		return nil
	}
	return k.within(ctx, true, func(ctx context.Context, store cp.SSHKeyStore) error {
		records, err := store.ListSSHKeys(ctx, tenantOf(p), p.SubjectID)
		if err != nil {
			return err
		}
		for _, record := range records {
			if record.ExpiresAt.Valid {
				record.Role = lowerRole(role, record.Role)
			} else {
				record.Role = role
			}
			record.LastSeenAt = now
			if _, err := store.UpdateSSHKey(ctx, record); err != nil {
				return err
			}
		}
		k.remember(who, role, now)
		return nil
	})
}

// remember forgets whoever it was told of the longest ago once there are too many. k.mu
// is held.
func (k *Keys) remember(who, role string, now float64) {
	k.turn++
	k.seen[who] = seen{role, now, k.turn}
	if len(k.seen) <= seenMax {
		return
	}
	oldest := who
	for other, one := range k.seen {
		if one.turn < k.seen[oldest].turn {
			oldest = other
		}
	}
	delete(k.seen, oldest)
}
