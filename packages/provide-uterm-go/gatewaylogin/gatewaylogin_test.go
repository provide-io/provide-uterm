//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package gatewaylogin

import (
	"bytes"
	"cmp"
	"context"
	"crypto/ecdsa"
	"crypto/elliptic"
	"crypto/rand"
	"crypto/x509"
	"encoding/pem"
	"errors"
	"log/slog"
	"strings"
	"testing"
	"testing/synctest"
	"time"

	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/audit"
	cp "github.com/provide-io/provide-uterm/packages/provide-uterm-go/controlplane"
	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/controlplane/memory"
	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/gatewaypass"
	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/serverauth"
	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/serverconfig"
	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/sshkeytext"
	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/withdrawal"
)

const (
	origin = "https://uterm.example.com"
	person = "192.0.2.7"
	begins = 1_800_000_000
)

var errDisk = errors.New("disk")

// faulty is a control plane where one thing fails.
type faulty struct {
	cp.Engine
	at string
}

type faultyKeys struct {
	cp.SSHKeyStore
	plane *faulty
}

type faultyTx struct {
	cp.Tx
	plane *faulty
}

func (f *faulty) fails(at string) error {
	if f.at == at {
		return errDisk
	}
	return nil
}

func (f *faulty) Begin(ctx context.Context) (cp.Tx, error) {
	if err := f.fails("begin"); err != nil {
		return nil, err
	}
	tx, err := f.Engine.Begin(ctx)
	return faultyTx{tx, f}, err
}

func (f *faulty) SSHKeyStore(tx cp.Tx) cp.SSHKeyStore {
	return faultyKeys{f.Engine.SSHKeyStore(tx.(faultyTx).Tx), f}
}

func (tx faultyTx) Commit(ctx context.Context) error {
	return cmp.Or(tx.plane.fails("commit"), tx.Tx.Commit(ctx))
}

func (k faultyKeys) GetSSHKey(ctx context.Context, fingerprint string) (*cp.SSHKeyRecord, error) {
	if err := k.plane.fails("get"); err != nil {
		return nil, err
	}
	return k.SSHKeyStore.GetSSHKey(ctx, fingerprint)
}

func (k faultyKeys) ListSSHKeys(ctx context.Context, tenant cp.NullString, subject string) ([]cp.SSHKeyRecord, error) {
	if err := k.plane.fails("list"); err != nil {
		return nil, err
	}
	return k.SSHKeyStore.ListSSHKeys(ctx, tenant, subject)
}

func (k faultyKeys) CountSSHKeys(ctx context.Context) (int, error) {
	count, err := k.SSHKeyStore.CountSSHKeys(ctx)
	if k.plane.at == "full" {
		return MaxKeys, nil
	}
	return count, err
}

func (k faultyKeys) UpdateSSHKey(ctx context.Context, record cp.SSHKeyRecord) (bool, error) {
	if err := k.plane.fails("update"); err != nil {
		return false, err
	}
	return k.SSHKeyStore.UpdateSSHKey(ctx, record)
}

// rig is the logins of a server with two gateways, one of which may bring admins.
type rig struct {
	*testing.T
	*Logins
	plane   *faulty
	now     float64
	refuses string // the gateway that asks too often
	private *ecdsa.PrivateKey
	events  []audit.Event
	log     bytes.Buffer
}

func newRig(t *testing.T) *rig {
	t.Helper()
	private, err := ecdsa.GenerateKey(elliptic.P256(), rand.Reader)
	if err != nil {
		t.Fatal(err)
	}
	der, err := x509.MarshalPKIXPublicKey(&private.PublicKey)
	if err != nil {
		t.Fatal(err)
	}
	public := string(pem.EncodeToMemory(&pem.Block{Type: "PUBLIC KEY", Bytes: der}))
	r := &rig{T: t, now: begins - 60, private: private, plane: &faulty{Engine: memory.New(cp.Config{Backend: cp.BackendMemory})}}
	clock := func() float64 { return r.now }
	r.Logins, err = New(Config{
		Gateways: []serverconfig.GatewayConfig{
			{ID: "office", PublicKey: public}, {ID: "branch", PublicKey: public, AllowAdmin: true},
		},
		ClockSkewSeconds: 30, PublicBaseURL: origin, Keys: NewKeys(r.plane, 30, clock), Clock: clock,
		Allow: func(gateway string) bool { return gateway != r.refuses },
		SessionTenant: func(id string) *string {
			if id != "s1" {
				return nil
			}
			return new("acme")
		},
		Record: func(event audit.Event) { r.events = append(r.events, event) },
		Logger: slog.New(slog.NewTextHandler(&r.log, nil)),
	})
	if err != nil {
		t.Fatal(err)
	}
	r.now = begins
	return r
}

func who(subject, role, tenant string) *serverauth.Principal {
	p := &serverauth.Principal{SubjectID: subject, Roles: serverauth.NewSet(role), Scopes: serverauth.NewSet("*")}
	if tenant != "" {
		p.TenantID = &tenant
	}
	return p
}

func keyNamed(name string) sshkeytext.PublicKey {
	return sshkeytext.PublicKey{Type: "ssh-ed25519", Text: "ssh-ed25519 " + name, Fingerprint: "SHA256:" + (name + strings.Repeat("A", 43))[:43]}
}

func (r *rig) add(p *serverauth.Principal, key string) {
	r.Helper()
	if _, err := r.Keys.AddOwn(r.Context(), p, keyNamed(key), key); err != nil {
		r.Fatal(err)
	}
}

func (r *rig) knock(gateway, key string, door Door) (*Login, error) {
	return r.Admit(r.Context(), Knock{Door: door, Peer: "10.0.0.1", Authorization: []string{gatewaypass.Make(r.private, gatewaypass.Order{
		Gateway: gateway, Audience: origin, Act: door.Act, Fingerprint: keyNamed(key).Fingerprint, Address: person,
		SessionID: door.SessionID, Now: time.Unix(int64(r.now), 0),
	})}})
}

func (r *rig) opens(gateway, key string) (*Login, *withdrawal.Visit) {
	r.Helper()
	login, err := r.knock(gateway, key, Door{gatewaypass.ActOpen, "s1"})
	if err != nil {
		r.Fatal(err)
	}
	visit := &withdrawal.Visit{}
	r.Opened(login, visit)
	return login, visit
}

// wrote is what was written down since the last time, as action and reason or role.
func (r *rig) wrote() string {
	var all []string
	for _, event := range r.events {
		all = append(all, event.Action+" "+cmp.Or(event.Detail["reason"], event.Detail["role"]).(string))
	}
	r.events = nil
	return strings.Join(all, ", ")
}

func statusOf(err error) int {
	var refused RefusedError
	if errors.As(err, &refused) {
		return refused.Status
	}
	return 0
}

func TestDoors(t *testing.T) {
	for _, row := range []struct {
		socket       bool
		method, path string
		want         Door
	}{
		{false, "POST", "/api/gateway/key", Door{Act: "key"}},
		{false, "GET", "/api/gateway/sessions", Door{Act: "sessions"}},
		{false, "GET", "/api/gateway/key", Door{}},
		{false, "GET", "/ws/browser/s1/term", Door{}},
		{true, "GET", "/ws/browser/s-1/term", Door{"open", "s-1"}},
		{true, "GET", "/ws/browser/s-1/term/", Door{}},
		{true, "GET", "/ws/browser/s 1/term", Door{}},
		{true, "GET", "/ws/worker/s1/term", Door{}},
		{true, "GET", "/api/gateway/sessions", Door{}},
	} {
		if got := DoorOf(row.socket, row.method, row.path); got != row.want {
			t.Errorf("%t %s %s: %+v", row.socket, row.method, row.path, got)
		}
	}
}

func TestComingIn(t *testing.T) {
	r := newRig(t)
	r.add(who("alice", "admin", "acme"), "a")
	login, err := r.knock("branch", "a", Door{gatewaypass.ActOpen, "s1"})
	if err != nil || login.Role != "admin" {
		t.Fatalf("%+v %v", login, err)
	}
	p := login.Principal()
	if p.SubjectID != "alice" || *p.TenantID != "acme" || !p.Roles.Has("admin") || len(p.Roles) != 1 || p.Gateway != "branch" ||
		p.Claims["gateway"] != "branch" || p.Claims["ssh_key"] != keyNamed("a").Fingerprint || !p.Scopes.Has("*") {
		t.Errorf("came in as %+v", p)
	}
	event := r.events[0]
	if event.Action != "gateway.login" || event.Principal != "alice" || *event.TenantID != "acme" || event.SessionID != "s1" ||
		*event.SessionTenantID != "acme" || event.SourceIP != "10.0.0.1" || event.Detail["address"] != person ||
		event.Detail["act"] != "open" || event.Detail["fingerprint"] != keyNamed("a").Fingerprint {
		t.Errorf("wrote %+v", event)
	}
	r.add(who("root", "viewer", ""), "root")
	if login, err := r.knock("office", "root", Door{Act: "sessions"}); err != nil || login.Principal().TenantID != nil {
		t.Errorf("a person of no tenant: %+v %v", login, err)
	}
	r.events = nil
	if login, _ := r.knock("office", "a", Door{Act: "sessions"}); login.Role != "operator" || r.wrote() != "gateway.login operator" {
		t.Errorf("through a gateway that brings no admins: %+v", login)
	}
	if login, err := r.knock("office", "a", Door{Act: "key"}); login == nil || err != nil || r.wrote() != "" {
		t.Errorf("a known key: %+v %v", login, err)
	}
	if login, err := r.knock("office", "b", Door{Act: "key"}); login != nil || err != nil || r.wrote() != "gateway.refused unknown_key" {
		t.Errorf("an unknown key: %+v %v", login, err)
	}
	if _, err := r.knock("office", "b", Door{Act: "sessions"}); statusOf(err) != 401 || err.Error() != "Unauthorized" || r.wrote() != "gateway.refused unknown_key" {
		t.Errorf("the sessions of an unknown key: %v", err)
	}
	if _, err := r.knock("office", "a", Door{}); statusOf(err) != 401 || r.wrote() != "gateway.refused no_door" {
		t.Errorf("away from the doors: %v", err)
	}
	r.now = begins - 58
	if _, err := r.knock("office", "a", Door{Act: "key"}); statusOf(err) != 503 || r.wrote() != "gateway.refused before_start" {
		t.Errorf("too soon after the start: %v", err)
	}
	r.now = begins
	r.refuses = "office"
	if _, err := r.knock("office", "a", Door{Act: "key"}); statusOf(err) != 429 || r.wrote() != "gateway.refused rate" {
		t.Errorf("too often: %v", err)
	}
	r.plane.at = "get"
	if _, err := r.knock("branch", "a", Door{Act: "key"}); !errors.Is(err, errDisk) || r.wrote() != "" {
		t.Errorf("no store: %v", err)
	}
}

func TestWhatAServerNeedsForItsGateways(t *testing.T) {
	config := Config{PublicBaseURL: "nowhere", Clock: func() float64 { return 0 }}
	if _, err := New(config); err == nil || !strings.HasPrefix(err.Error(), "auth.gateways: server.public_base_url ") {
		t.Errorf("no address: %v", err)
	}
	config.PublicBaseURL, config.Gateways = origin, []serverconfig.GatewayConfig{{ID: "office", PublicKey: "none"}}
	if _, err := New(config); err == nil || !strings.HasPrefix(err.Error(), "auth.gateways: public_key of 'office' ") {
		t.Errorf("no key: %v", err)
	}
}

func TestAKeyThatIsAdded(t *testing.T) {
	r := newRig(t)
	ctx, alice, root := t.Context(), who("alice", "operator", "acme"), who("root", "operator", "acme")
	r.add(alice, "a")
	if _, err := r.Keys.AddOwn(ctx, root, keyNamed("a"), "a"); !errors.Is(err, ErrKeyTaken) {
		t.Errorf("twice: %v", err)
	}
	given, err := r.Keys.AddFor(ctx, root, keyNamed("b"), "b", Owner{"robot", "admin", 60})
	if err != nil || given.Role != "operator" || given.ExpiresAt != cp.Float(begins+60) || given.CreatedBy != "root" ||
		given.SubjectID != "robot" || given.TenantID != cp.Str("acme") {
		t.Errorf("nobody gives more than they may: %+v %v", given, err)
	}
	var tooMany TooManyKeysError
	for number := range MaxKeysPerSubject - 1 {
		r.add(alice, strings.Repeat("x", number+2))
	}
	if _, err := r.Keys.AddOwn(ctx, alice, keyNamed("c"), "c"); !errors.As(err, &tooMany) || err.Error() != "at most 20 keys for one person" {
		t.Errorf("a person's twenty-first: %v", err)
	}
	r.plane.at = "full"
	if _, err := r.Keys.AddOwn(ctx, root, keyNamed("c"), "c"); !errors.As(err, &tooMany) || err.Error() != "this server has no room for another key" {
		t.Errorf("no room: %v", err)
	}
	for _, at := range []string{"begin", "get", "list", "commit"} {
		r.plane.at = at
		if _, err := r.Keys.AddOwn(ctx, root, keyNamed("c"), "c"); !errors.Is(err, errDisk) {
			t.Errorf("%s: %v", at, err)
		}
	}
}

func TestWhoseKeysAreWhose(t *testing.T) {
	r := newRig(t)
	ctx := t.Context()
	people := map[string]*serverauth.Principal{
		"alice": who("alice", "operator", "acme"), "namesake": who("alice", "operator", "globex"),
		"boss": who("boss", "admin", "acme"), "root": who("root", "admin", ""),
	}
	for name, p := range people {
		r.add(p, name)
	}
	for _, row := range []struct {
		who     string
		asAdmin bool
		want    int
	}{{"alice", false, 1}, {"boss", false, 1}, {"boss", true, 2}, {"root", false, 1}, {"root", true, 4}} {
		if found, err := r.Keys.ListFor(ctx, people[row.who], row.asAdmin); err != nil || len(found) != row.want {
			t.Errorf("%s, as an admin %t, sees %d keys, %v", row.who, row.asAdmin, len(found), err)
		}
	}
	for _, row := range []struct {
		who, key string
		asAdmin  bool
		removed  bool
	}{
		{"alice", "namesake", false, false}, {"alice", "boss", false, false}, {"boss", "alice", false, false},
		{"boss", "namesake", true, false}, {"boss", "root", true, false}, {"boss", "nobody", true, false},
		{"boss", "alice", true, true}, {"boss", "boss", false, true}, {"root", "namesake", true, true},
	} {
		removed, err := r.Keys.Remove(ctx, keyNamed(row.key).Fingerprint, people[row.who], row.asAdmin)
		if err != nil || (removed != nil) != row.removed {
			t.Errorf("%s removes the key of %s: %+v %v", row.who, row.key, removed, err)
		}
	}
	r.plane.at = "list"
	if _, err := r.Keys.ListFor(ctx, people["alice"], false); !errors.Is(err, errDisk) {
		t.Errorf("a list: %v", err)
	}
	r.plane.at = "get"
	if _, err := r.Keys.Remove(ctx, keyNamed("root").Fingerprint, people["root"], true); !errors.Is(err, errDisk) {
		t.Errorf("a removal: %v", err)
	}
}

func TestKeysFollowTheirPerson(t *testing.T) {
	r := newRig(t)
	ctx := t.Context()
	r.add(who("alice", "operator", "acme"), "own")
	if _, err := r.Keys.AddFor(ctx, who("root", "admin", "acme"), keyNamed("given"), "given", Owner{"alice", "operator", 10 * dayS}); err != nil {
		t.Fatal(err)
	}
	follows := func(p *serverauth.Principal, own, given string, seenAt float64) {
		t.Helper()
		if err := r.Keys.SignedIn(ctx, p); err != nil {
			t.Fatal(err)
		}
		records, _ := r.Keys.lookUpAll(ctx, []string{keyNamed("own").Fingerprint, keyNamed("given").Fingerprint})
		mine, theirs := records[keyNamed("own").Fingerprint], records[keyNamed("given").Fingerprint]
		if mine.Role != own || theirs.Role != given || mine.LastSeenAt != seenAt {
			t.Errorf("%s as %v: %s since %v and %s", p.SubjectID, p.Roles, mine.Role, mine.LastSeenAt-begins, theirs.Role)
		}
	}
	link := who("alice", "admin", "acme")
	link.TunnelShare = true
	r.now += 10
	follows(link, "operator", "operator", begins)
	follows(who("alice", "admin", ""), "operator", "operator", begins)
	follows(who("alice", "admin", "acme"), "admin", "operator", begins+10)
	r.now += seenEveryS - 1
	follows(who("alice", "admin", "acme"), "admin", "operator", begins+10)
	follows(who("alice", "viewer", "acme"), "viewer", "viewer", begins+9+seenEveryS)
	r.now += seenEveryS
	follows(who("alice", "viewer", "acme"), "viewer", "viewer", begins+9+2*seenEveryS)
	follows(who("alice", "admin", "acme"), "admin", "viewer", begins+9+2*seenEveryS)
	for _, at := range []string{"list", "update"} {
		r.plane.at = at
		if err := r.Keys.SignedIn(ctx, who("alice", "operator", "acme")); !errors.Is(err, errDisk) {
			t.Errorf("%s: %v", at, err)
		}
	}
}

// Who has not been heard of for the longest time is forgotten first.
func TestPeopleAreForgotten(t *testing.T) {
	r := newRig(t)
	r.Keys.mu.Lock()
	defer r.Keys.mu.Unlock()
	r.Keys.remember("first", "viewer", 1)
	r.Keys.remember("second", "viewer", 1)
	for range seenMax - 1 {
		r.Keys.remember("first", "viewer", 1)
		r.Keys.remember(rand.Text(), "viewer", 1)
	}
	_, first := r.Keys.seen["first"]
	_, second := r.Keys.seen["second"]
	if len(r.Keys.seen) != seenMax || !first || second {
		t.Errorf("%d people, the first %t, the second %t", len(r.Keys.seen), first, second)
	}
}

func TestWhatWasOpenedEndsWithItsKey(t *testing.T) {
	alice, root := who("alice", "operator", "acme"), who("root", "admin", "acme")
	ends := map[string]struct {
		gateway string
		happens func(*rig)
		reason  string // "" goes on
		wrote   string
	}{
		"removed": {"office", func(r *rig) {
			_, _ = r.Keys.Remove(r.Context(), keyNamed("a").Fingerprint, alice, false)
		}, "this SSH key was removed", "gateway.closed unknown_key"},
		"registered again": {"office", func(r *rig) {
			_, _ = r.Keys.Remove(r.Context(), keyNamed("a").Fingerprint, alice, false)
			r.now++
			r.add(alice, "a")
		}, "this SSH key was removed", "gateway.closed unknown_key"},
		"of somebody else": {"office", func(r *rig) {
			_, _ = r.Keys.Remove(r.Context(), keyNamed("a").Fingerprint, alice, false)
			r.add(who("bob", "operator", "acme"), "a")
		}, "this SSH key was removed", "gateway.closed unknown_key"},
		"of another tenant": {"office", func(r *rig) {
			_, _ = r.Keys.Remove(r.Context(), keyNamed("a").Fingerprint, alice, false)
			r.add(who("alice", "operator", ""), "a")
		}, "this SSH key was removed", "gateway.closed unknown_key"},
		"asleep": {"office", func(r *rig) { r.now += 30 * dayS },
			"sign in to the web page to use this SSH key again", "gateway.closed idle_key"},
		"raised": {"branch", func(r *rig) { _ = r.Keys.SignedIn(r.Context(), who("alice", "admin", "acme")) },
			"your role has changed: connect again", "gateway.closed role_changed"},
		"raised beyond the gateway": {"office", func(r *rig) { _ = r.Keys.SignedIn(r.Context(), who("alice", "admin", "acme")) }, "", ""},
		"left alone":                {"office", func(*rig) {}, "", ""},
	}
	for name, row := range ends {
		t.Run(name, func(t *testing.T) {
			r := newRig(t)
			r.add(alice, "a")
			_, visit := r.opens(row.gateway, "a")
			r.events = nil
			row.happens(r)
			if err := r.Recheck(t.Context()); err != nil {
				t.Fatal(err)
			}
			end, wrote := visit.End(), r.wrote()
			if row.reason == "" && end != nil || row.reason != "" && (end == nil || *end != withdrawal.Changed(row.reason)) || wrote != row.wrote {
				t.Errorf("ended %+v, wrote %q", end, wrote)
			}
			if open := len(r.opened()); open != 0 && row.reason != "" {
				t.Errorf("%d are open", open)
			}
		})
	}
	t.Run("expired", func(t *testing.T) {
		r := newRig(t)
		if _, err := r.Keys.AddFor(t.Context(), root, keyNamed("a"), "a", Owner{"robot", "viewer", 60}); err != nil {
			t.Fatal(err)
		}
		_, visit := r.opens("office", "a")
		r.now += 60
		if err := r.Recheck(t.Context()); err != nil || visit.End() == nil || visit.End().Reason != "this SSH key has expired" {
			t.Errorf("%+v %v", visit.End(), err)
		}
	})
	t.Run("closed by its person", func(t *testing.T) {
		r := newRig(t)
		r.add(alice, "a")
		login, visit := r.opens("office", "a")
		r.events = nil
		visit.Close()
		r.end(login, unknownKey)
		if err := r.Recheck(t.Context()); err != nil || visit.End() != nil || r.wrote() != "" {
			t.Errorf("%+v %v", visit.End(), err)
		}
	})
}

// Keys that cannot be looked up have not ended, but not for ever.
func TestLookingAgain(t *testing.T) {
	synctest.Test(t, func(t *testing.T) {
		r := newRig(t)
		r.add(who("alice", "operator", "acme"), "a")
		_, visit := r.opens("office", "a")
		r.events = nil
		ctx, cancel := context.WithCancel(t.Context())
		over := make(chan struct{})
		go func() {
			defer close(over)
			r.KeepRechecking(ctx)
		}()
		pass := func(d time.Duration) {
			time.Sleep(d)
			synctest.Wait()
		}
		breaks := func(at string) {
			r.Keys.mu.Lock()
			r.plane.at = at
			r.Keys.mu.Unlock()
		}
		// Outages that together are longer than what is borne at once.
		for range 3 {
			breaks("get")
			pass(200 * time.Second)
			breaks("")
			pass(65 * time.Second)
		}
		if visit.End() != nil {
			t.Fatalf("ended with %+v", visit.End())
		}
		breaks("get")
		pass(withdrawal.GiveUpAfter)
		if visit.End() != nil {
			t.Fatalf("ended early with %+v", visit.End())
		}
		pass(time.Second)
		if end := visit.End(); end == nil || end.Reason != "this SSH key cannot be checked at the moment" || r.wrote() != "gateway.closed unchecked" {
			t.Errorf("ended with %+v", end)
		}
		if !strings.Contains(r.log.String(), "gateway_recheck_failed again_in_s=1 failed=true") || strings.Contains(r.log.String(), "error=disk") {
			t.Errorf("logged %s", &r.log)
		}
		cancel()
		<-over
	})
}
