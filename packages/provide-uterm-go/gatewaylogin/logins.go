//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package gatewaylogin

import (
	"context"
	"crypto/ecdsa"
	"fmt"
	"log/slog"
	"net/http"
	"regexp"
	"slices"
	"sync"
	"time"

	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/audit"
	cp "github.com/provide-io/provide-uterm/packages/provide-uterm-go/controlplane"
	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/gatewaypass"
	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/internal/diagnostics"
	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/screen"
	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/serverauth"
	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/serverconfig"
	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/withdrawal"
)

const (
	// LookupsPerS is how many passes of one gateway are judged in a second, and at once.
	LookupsPerS = 100
	// RecheckEvery is how often the keys of the open sockets are looked up.
	RecheckEvery = 500 * time.Millisecond

	roleChanged = "role_changed"
	unchecked   = "unchecked"
)

// ended is what a person is told, by why their connection has ended.
var ended = map[string]string{
	unknownKey:  "this SSH key was removed",
	expiredKey:  "this SSH key has expired",
	idleKey:     "sign in to the web page to use this SSH key again",
	roleChanged: "your role has changed: connect again",
	unchecked:   "this SSH key cannot be checked at the moment",
}

// Door is what a pass opens, and the session behind it if there is one.
type Door struct{ Act, SessionID string }

var openDoor = regexp.MustCompile(`^/ws/browser/([` + screen.PyWord + `\-]+)/term$`)

// DoorOf is the door that a request is at, the zero value if it is at none.
func DoorOf(isSocket bool, method, path string) Door {
	if isSocket {
		if match := openDoor.FindStringSubmatch(path); match != nil {
			return Door{gatewaypass.ActOpen, match[1]}
		}
		return Door{}
	}
	return map[string]Door{
		"POST /api/gateway/key":     {Act: gatewaypass.ActKey},
		"GET /api/gateway/sessions": {Act: gatewaypass.ActSessions},
	}[method+" "+path]
}

// Knock is a request that carries a pass.
type Knock struct {
	Authorization []string
	// OtherCredentials is whether a cookie or an API key came with it.
	OtherCredentials bool
	Door             Door
	// Peer is who sent it: the gateway, or whatever is in front of this server.
	Peer string
}

// RefusedError is that nothing is opened. Whoever asked is told no more than the status.
type RefusedError struct{ Status int }

func (e RefusedError) Error() string { return http.StatusText(e.Status) }

// Login is a person who came in through a gateway.
type Login struct {
	said   *gatewaypass.Pass
	record cp.SSHKeyRecord
	// Role is what they may at most do there.
	Role string
}

// Principal is who it is.
func (l *Login) Principal() *serverauth.Principal {
	return &serverauth.Principal{
		SubjectID: l.record.SubjectID,
		TenantID:  tenantIn(&l.record),
		Roles:     serverauth.NewSet(l.Role),
		Scopes:    serverauth.NewSet("*"),
		Claims:    map[string]any{"gateway": l.said.Gateway, "ssh_key": l.record.Fingerprint},
		Gateway:   l.said.Gateway,
	}
}

// Config is what the logins of a server need.
type Config struct {
	Gateways         []serverconfig.GatewayConfig
	ClockSkewSeconds int
	PublicBaseURL    string
	Keys             *Keys
	// Clock is the wall clock, in seconds.
	Clock func() float64
	// Allow is whether that gateway may have another lookup now.
	Allow func(gateway string) bool
	// SessionTenant is the tenant of a session, nil for none or an unknown session.
	SessionTenant func(sessionID string) *string
	Record        func(audit.Event)
	Logger        *slog.Logger
}

// Logins are the people who come through the configured gateways. Port of
// gateway_login.GatewayLogins.
type Logins struct {
	Keys   *Keys
	config Config
	admins map[string]bool // whether a gateway may bring admins

	mu       sync.Mutex // guards all below
	verifier *gatewaypass.Verifier
	open     []opening // in the order in which they came
}

// opening is a connection that somebody who came in has open.
type opening struct {
	login *Login
	visit *withdrawal.Visit
}

// New are the logins of a server that starts now.
func New(config Config) (*Logins, error) {
	audience, err := gatewaypass.Audience(config.PublicBaseURL)
	if err != nil {
		return nil, fmt.Errorf("auth.gateways: server.public_base_url %w", err)
	}
	logins := &Logins{
		Keys: config.Keys, config: config, admins: map[string]bool{},
		verifier: &gatewaypass.Verifier{
			Gateways: map[string]*ecdsa.PublicKey{}, Audience: audience, SkewS: config.ClockSkewSeconds,
			StartedAt: config.Clock(), Allow: config.Allow, Used: gatewaypass.NewUsed(gatewaypass.MaxUsed),
		},
	}
	for _, gateway := range config.Gateways {
		key, err := gatewaypass.LoadKey(gateway.PublicKey)
		if err != nil {
			return nil, fmt.Errorf("auth.gateways: public_key of '%s' %w", gateway.ID, err)
		}
		logins.verifier.Gateways[gateway.ID], logins.admins[gateway.ID] = key, gateway.AllowAdmin
	}
	return logins, nil
}

// Admit is who knocks; nil at the door ActKey for a key that opens nothing. Anything else
// that is refused is a [RefusedError], after it was written to the audit trail why.
func (l *Logins) Admit(ctx context.Context, knock Knock) (*Login, error) {
	said, err := l.verified(knock)
	if err != nil {
		return nil, err
	}
	record, refused, err := l.Keys.lookUp(ctx, said.Fingerprint, said.Act == gatewaypass.ActOpen)
	if err != nil {
		return nil, err
	}
	if refused != "" {
		l.record("gateway.refused", said, record, knock.Peer, "reason", refused)
		if said.Act == gatewaypass.ActKey {
			return nil, nil
		}
		return nil, RefusedError{http.StatusUnauthorized}
	}
	login := &Login{said, *record, l.role(said.Gateway, record)}
	if said.Act != gatewaypass.ActKey {
		l.record("gateway.login", said, record, knock.Peer, "role", login.Role)
	}
	return login, nil
}

func (l *Logins) verified(knock Knock) (*gatewaypass.Pass, error) {
	refusal := &gatewaypass.RefusedError{Reason: "no_door"}
	// Away from the doors it is not even read: whatever it says, it opens nothing there.
	if knock.Door.Act != "" {
		l.mu.Lock()
		said, err := l.verifier.Verify(gatewaypass.Request{
			Authorization: knock.Authorization, OtherCredentials: knock.OtherCredentials,
			Act: knock.Door.Act, SessionID: knock.Door.SessionID, Now: l.config.Clock(),
		})
		l.mu.Unlock()
		if err == nil {
			return said, nil
		}
		refusal = err.(*gatewaypass.RefusedError) // as it always is
	}
	l.record("gateway.refused", refusal.Said, nil, knock.Peer, "reason", refusal.Reason)
	switch refusal.Reason {
	case gatewaypass.RateReason:
		return nil, RefusedError{http.StatusTooManyRequests}
	case gatewaypass.BeforeStartReason:
		// Whoever is told 401 is not let in, and does not ask again.
		return nil, RefusedError{http.StatusServiceUnavailable}
	}
	return nil, RefusedError{http.StatusUnauthorized}
}

func (l *Logins) role(gateway string, record *cp.SSHKeyRecord) string {
	if l.admins[gateway] {
		return record.Role
	}
	return lowerRole(record.Role, "operator")
}

// record writes an action down. What said holds was signed by its gateway, or it is nil.
func (l *Logins) record(action string, said *gatewaypass.Pass, record *cp.SSHKeyRecord, peer, name, detail string) {
	event := audit.Event{Action: action, SourceIP: peer, Detail: map[string]any{name: detail}}
	if said != nil {
		event.SessionID = said.SessionID
		event.SessionTenantID = l.config.SessionTenant(said.SessionID)
		event.Detail["gateway"], event.Detail["fingerprint"] = said.Gateway, said.Fingerprint
		event.Detail["address"], event.Detail["act"] = said.Address, said.Act
	}
	if record != nil {
		event.Principal, event.TenantID = record.SubjectID, tenantIn(record)
	}
	l.config.Record(event)
}

// Opened watches the key of login, with which visit was opened, until that is over.
func (l *Logins) Opened(login *Login, visit *withdrawal.Visit) {
	l.mu.Lock()
	l.open = append(l.open, opening{login, visit})
	l.mu.Unlock()
	visit.WhenOver(func() { l.forget(login) })
}

// forget no longer watches login, and returns the visit if it still was.
func (l *Logins) forget(login *Login) *withdrawal.Visit {
	l.mu.Lock()
	defer l.mu.Unlock()
	i := slices.IndexFunc(l.open, func(one opening) bool { return one.login == login })
	if i < 0 {
		return nil
	}
	visit := l.open[i].visit
	l.open = slices.Delete(l.open, i, i+1)
	return visit
}

// opened are the logins that have something open.
func (l *Logins) opened() []*Login {
	l.mu.Lock()
	defer l.mu.Unlock()
	logins := make([]*Login, 0, len(l.open))
	for _, one := range l.open {
		logins = append(logins, one.login)
	}
	return logins
}

// Recheck ends what was opened with keys that would not open it now.
func (l *Logins) Recheck(ctx context.Context) error {
	logins := l.opened()
	if len(logins) == 0 {
		return nil
	}
	fingerprints := make([]string, len(logins))
	for i, login := range logins {
		fingerprints[i] = login.record.Fingerprint
	}
	records, err := l.Keys.lookUpAll(ctx, fingerprints)
	if err != nil {
		return err
	}
	for _, login := range logins {
		if why := l.whyEnded(login, records[login.record.Fingerprint]); why != "" {
			l.end(login, why)
		}
	}
	return nil
}

func (l *Logins) end(login *Login, why string) {
	if visit := l.forget(login); visit != nil {
		visit.Finish(withdrawal.Changed(ended[why]))
		l.record("gateway.closed", login.said, &login.record, "", "reason", why)
	}
}

func (l *Logins) whyEnded(login *Login, record *cp.SSHKeyRecord) string {
	was := login.record
	if record != nil && (record.CreatedAt != was.CreatedAt || record.TenantID != was.TenantID || record.SubjectID != was.SubjectID) {
		// Removed, and registered again.
		record = nil
	}
	why := l.Keys.WhyRefused(record)
	if why == "" && l.role(login.said.Gateway, record) != login.Role {
		return roleChanged
	}
	return why
}

// KeepRechecking looks the keys of what is open up again and again, until ctx ends. Keys
// that cannot be looked up have not ended, but not for ever.
func (l *Logins) KeepRechecking(ctx context.Context) {
	var patience withdrawal.Patience
	pause := RecheckEvery
	for {
		select {
		case <-ctx.Done():
			return
		case <-time.After(pause):
		}
		pause = RecheckEvery
		err := l.Recheck(ctx)
		if err == nil {
			patience.Answered()
			continue
		}
		left, ok := patience.Pause(time.Now())
		diagnostics.Protect(l.config.Logger).Error("gateway_recheck_failed", "again_in_s", left.Seconds(), "error", err)
		if ok {
			pause = left
			continue
		}
		for _, login := range l.opened() {
			l.end(login, unchecked)
		}
	}
}
