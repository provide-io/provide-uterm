//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package withdrawal

import (
	"errors"
	"math"
	"net/http"
	"strings"

	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/serverauth"
	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/serverconfig"
	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/tunnel"
)

const (
	// atOnce is how many are judged at once: a policy engine is asked about each.
	atOnce = 32

	subjectOfKey = "apikey:"
)

// Judge judges once more whoever has something open, as if they came now.
//
// What they came with is not sent again: it is looked up what became of it. A link is good
// as long as the session has the token it was made of, and an API key as long as it was not
// revoked; both until they expire. The token of a tunnel's agent lets nobody in once it has
// expired, and whoever is in stays until it is taken back. Whoever is left is asked the
// same as at the door. The end of a sign-in ends whatever it opened, for there may be a new
// one, and only whoever comes back can say so. Port of withdrawal_judge.SessionJudge.
type Judge struct {
	Authz *serverauth.AuthorizationService
	// AdhocObservers is auth.allow_adhoc_browser_observers.
	AdhocObservers bool
	Definition     func(sessionID string) (*serverconfig.SessionDefinition, bool)
	Tokens         func(sessionID string) (tunnel.TokenRecord, bool)
	APIKeys        *serverauth.ApiKeyStore // nil without any
	// Clock is the wall clock, in seconds.
	Clock func() float64

	room chan struct{}
}

// NewJudge is judge, ready to judge.
func NewJudge(judge Judge) *Judge {
	judge.room = make(chan struct{}, atOnce)
	return &judge
}

// tokens are those of the session of visit, none if they were taken back.
func (j *Judge) tokens(visit *Visit) tunnel.TokenRecord {
	tokens, _ := j.Tokens(visit.SessionID)
	return tokens
}

// linkExpiry is when the link ends that visit was opened with: never without one, long ago
// if it was taken back.
func (j *Judge) linkExpiry(visit *Visit, held *Held) float64 {
	if held.Principal.Link == nil {
		return math.Inf(1)
	}
	tokens := j.tokens(visit)
	hash := tokens.ControlTokenHash
	if held.Principal.Link.TunnelShare {
		hash = tokens.ShareTokenHash
	}
	if hash == "" || hash != held.Principal.Link.LinkHash {
		return math.Inf(-1)
	}
	return tokens.ExpiresAt
}

func (j *Judge) keyExpiry(held *Held) float64 {
	id, of := strings.CutPrefix(held.Principal.SubjectID, subjectOfKey)
	if !of || j.APIKeys == nil { // pragma: allowlist secret
		return math.Inf(1)
	}
	// A key is never forgotten here: one that is not known is a name that an identity
	// provider gave somebody.
	key, known := j.APIKeys.Find(id)
	if known && key.Revoked {
		return math.Inf(-1)
	}
	if key.ExpiresAt == nil {
		return math.Inf(1)
	}
	return *key.ExpiresAt
}

func signInExpiry(held *Held) float64 {
	if held.Principal.SignedInUntil == nil {
		return math.Inf(1)
	}
	return *held.Principal.SignedInUntil
}

// lost reports whether the link, the key or the sign-in that opened visit is good no more;
// nobody has to be asked.
func (j *Judge) lost(visit *Visit, held *Held) bool {
	if visit.Door == Agent {
		return j.tokens(visit).WorkerTokenHash != held.TokenHash
	}
	return min(j.linkExpiry(visit, held), j.keyExpiry(held), signInExpiry(held)) <= j.Clock()
}

// cutOff reports whether visit is a viewer's of the session whose tokens were revoked.
func (j *Judge) cutOff(visit *Visit, held *Held) bool {
	return visit.Door != Agent && j.Authz.ShareViewerRevoked(held.Principal, visit.SessionID)
}

// goodForS is in how many seconds a link, a key or a sign-in of visit expires. What has
// expired already is not counted: it was judged by.
func (j *Judge) goodForS(visit *Visit, held *Held) float64 {
	left := math.Inf(1)
	if visit.Door == Agent {
		return left
	}
	now := j.Clock()
	for _, end := range []float64{j.linkExpiry(visit, held), j.keyExpiry(held), signInExpiry(held)} {
		if end > now {
			left = min(left, end-now)
		}
	}
	return left
}

// left is who somebody is by what is left of what they came with, nil for nobody.
func left(p *serverauth.Principal, linkGone, keyGone bool) *serverauth.Principal {
	switch {
	case keyGone && (linkGone || p.Link == nil), linkGone && p.IsOnlyALink():
		return nil
	case keyGone:
		// Somebody who only has a link, with what it is good for.
		alone := *p.Link
		alone.Link = p.Link
		return &alone
	case linkGone:
		alone := *p
		alone.Link = nil
		return &alone
	}
	return p
}

// Judge is how visit ends, nil if it does not. The error is that whoever knows did not say.
func (j *Judge) Judge(visit *Visit) (*End, error) {
	held := visit.Held()
	if visit.Door == Agent {
		if j.lost(visit, held) {
			return &TunnelEnded, nil
		}
		return nil, nil
	}
	now := j.Clock()
	linkGone, keyGone := j.linkExpiry(visit, held) <= now, j.keyExpiry(held) <= now
	if j.cutOff(visit, held) {
		return &LinkEnded, nil
	}
	if signInExpiry(held) <= now {
		return &SignedOut, nil
	}
	ended := AccessChanged
	if linkGone {
		ended = LinkEnded
	}
	principal := left(held.Principal, linkGone, keyGone)
	if principal == nil {
		ended.Status, ended.Detail = http.StatusUnauthorized, "authentication required"
		return &ended, nil
	}
	j.room <- struct{}{}
	defer func() { <-j.room }()
	return j.ask(visit, held, principal, ended, linkGone || keyGone)
}

// ask asks what principal may, who is what is left of whoever has visit open. less is
// whether something is gone for certain, and ended how it ends if that was needed.
func (j *Judge) ask(visit *Visit, held *Held, principal *serverauth.Principal, ended End, less bool) (*End, error) {
	session, known := j.Definition(visit.SessionID)
	if !known && !held.Adhoc {
		// The session was deleted. Nothing more comes of it, and one that is made with its
		// id ends what is still open.
		if less {
			return &ended, nil
		}
		return nil, nil
	}
	question := ""
	authz := j.Authz.Hearing(func(unanswered string) { question = unanswered })
	may := j.may(authz, visit.Door, held, principal, session)
	if may == all {
		return nil, nil
	}
	if question != "" {
		if less {
			// Nobody says that the rest is enough. Whoever has a right of their own comes
			// back once there is an answer.
			return &Unanswered, nil
		}
		return nil, errors.New("no answer to " + question)
	}
	if may == some {
		// Whoever comes back gets that, also when it was a link that gave more.
		return &AccessChanged, nil
	}
	if session != nil && !j.Authz.CanKnowOf(principal, session) {
		// What a request is answered now is what the next one will be.
		ended.Status, ended.Detail = http.StatusNotFound, "unknown session: "+session.SessionID
	}
	return &ended, nil
}

// how much somebody may of what they have open.
const (
	nothing = iota
	some
	all
)

// may is how much of what held has at a door principal may have.
func (j *Judge) may(authz *serverauth.AuthorizationService, door string, held *Held, principal *serverauth.Principal, session *serverconfig.SessionDefinition) int {
	if door == Terminal {
		role, onlyWatches := authz.BrowserRole(principal, session, j.AdhocObservers)
		if role == "" {
			return nothing
		}
		if serverauth.LowerRole(role, held.Role) || onlyWatches && held.Among {
			return some
		}
		return all
	}
	if session == nil {
		// Only a terminal is opened of a session that has no definition.
		return nothing
	}
	if door == Reader {
		if !authz.CanReadSession(principal, session) {
			return nothing
		}
		if held.Among && !authz.Reaches(principal, session) {
			return some
		}
		return all
	}
	if door == Console && !authz.HasCapability(principal, "graphical.session.attach") ||
		!authz.CanDriveSession(principal, session, "session.control.hijack") {
		return nothing
	}
	return all
}
