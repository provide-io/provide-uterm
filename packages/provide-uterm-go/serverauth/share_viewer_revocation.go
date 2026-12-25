//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package serverauth

import (
	"encoding/json"
	"errors"
	"slices"
	"strings"
	"sync"
)

// ShareViewerRevocationsMax bounds how many per-session revocation cutoffs are
// held at once (port of SHARE_VIEWER_REVOCATIONS_MAX). When the table is full a
// revoke for a session not already in it is refused (the route answers 429)
// rather than evicting a cutoff that may still protect another session.
const ShareViewerRevocationsMax = 10000

// ShareViewerRevocationsPerPrincipalMax bounds the cutoffs one revoking
// principal holds at once (port of SHARE_VIEWER_REVOCATIONS_PER_PRINCIPAL_MAX),
// so no single owner can fill the table. Past it, that principal's own oldest
// cutoff makes room for its newest (the route logs each eviction). A global
// admin is not capped.
const ShareViewerRevocationsPerPrincipalMax = 100

// ShareViewerRevocationTTLSeconds is how long a cutoff is kept at most (port
// of SHARE_VIEWER_REVOCATION_TTL_S). Share tokens must live well under this: a
// token that outlives its cutoff is admitted again. A capped revoker's cutoff
// can go sooner: it lasts min(24 h, until that principal's next
// ShareViewerRevocationsPerPrincipalMax revokes of other sessions), so a
// non-admin that revokes more sessions than that within one share-token
// lifetime readmits its oldest session's tokens.
const ShareViewerRevocationTTLSeconds = 86400.0

// ErrShareViewerRevocationsFull is returned by RevokeShareViewers when the
// cutoff table is full of live cutoffs and this session holds none yet, and by
// RevokeShareViewerSubject when the subject table is full and this subject
// holds none yet.
var ErrShareViewerRevocationsFull = errors.New("share-viewer revocation table is full")

// shareViewerRevocations is the per-session cutoff table behind
// AuthorizationService. The zero value is ready to use.
type shareViewerRevocations struct {
	mu      sync.Mutex
	cutoffs map[string]float64
	order   []string // oldest first
	// revokers maps a session to the capped principal it counts against (the
	// one that first revoked it, while it is held); byRevoker lists each such
	// principal's sessions, oldest first.
	revokers  map[string]string
	byRevoker map[string][]string
	// subjectCutoffs holds the cutoffs of single share subjects (see
	// RevokeShareViewerSubject), subjectOrder their keys oldest first, and
	// subjectsBySession each session's subjects, so neither a session's count
	// nor its deletion needs a scan.
	subjectCutoffs    map[subjectKey]float64
	subjectOrder      []subjectKey
	subjectsBySession map[string]map[string]struct{}
}

// withoutID removes id from an oldest-first list. Ageing out and eviction
// both take the oldest, so that case is a re-slice rather than a scan.
func withoutID[T comparable](ids []T, id T) []T {
	if len(ids) > 0 && ids[0] == id {
		return ids[1:]
	}
	return slices.DeleteFunc(ids, func(other T) bool { return other == id })
}

// dropLocked removes sessionID's cutoff, if any. The caller holds mu.
func (r *shareViewerRevocations) dropLocked(sessionID string) {
	if _, seen := r.cutoffs[sessionID]; !seen {
		return
	}
	delete(r.cutoffs, sessionID)
	r.order = withoutID(r.order, sessionID)
	revoker, capped := r.revokers[sessionID]
	if !capped {
		return
	}
	delete(r.revokers, sessionID)
	mine := withoutID(r.byRevoker[revoker], sessionID)
	if len(mine) == 0 {
		delete(r.byRevoker, revoker)
	} else {
		r.byRevoker[revoker] = mine
	}
}

// IsShareViewer reports whether p is a read-only share grant for sessionID: a
// "share:{sessionID}:..." subject holding nothing beyond the viewer role and no
// session-scoped admin grant (port of is_share_viewer). A tunnel share
// operator uses the same subject prefix but holds a scoped admin grant, so it
// is not one.
func IsShareViewer(p *Principal, sessionID string) bool {
	// A tunnel share viewer is revoked by rotating the tunnel's tokens; the
	// viewer cutoff would also refuse the links a rotation hands out.
	if p == nil || p.TunnelShare || p.AdminSessionScope != nil || !strings.HasPrefix(p.SubjectID, "share:"+sessionID+":") {
		return false
	}
	for role := range p.Roles {
		if role != "viewer" {
			return false
		}
	}
	return true
}

// issuedAt returns the token's numeric iat claim.
func issuedAt(p *Principal) (float64, bool) {
	switch v := p.Claims["iat"].(type) {
	case float64:
		return v, true
	case json.Number:
		f, err := v.Float64()
		return f, err == nil
	}
	return 0, false
}

// RevokeShareViewers refuses every share-viewer token for sessionID issued at
// or before now (wall-clock seconds, the clock a token's iat is written in) and
// returns the cutoff. A token issued in the same second is refused too: iat has
// one-second resolution, so it cannot say which side of the cutoff it fell on.
// A new cutoff counts against no principal (a global admin's revoke); see
// RevokeShareViewersBy.
func (s *AuthorizationService) RevokeShareViewers(sessionID string, now float64) (float64, error) {
	cutoff, _, err := s.revoke(sessionID, now, "", false)
	return cutoff, err
}

// RevokeShareViewersBy is RevokeShareViewers with a new cutoff counted against
// revoker, who holds at most ShareViewerRevocationsPerPrincipalMax of them,
// its oldest evicted first. Every revoker is capped, an empty subject
// included, as in the other ports; a global admin revokes through
// RevokeShareViewers. evicted names the session whose cutoff that eviction
// dropped, or is empty (a session ID never is). A re-revoke moves the cutoff
// forward but leaves it counted against whoever held it, so no principal can
// pull another's cutoff into its own quota and then flush it out.
func (s *AuthorizationService) RevokeShareViewersBy(sessionID string, now float64, revoker string) (cutoff float64, evicted string, err error) {
	return s.revoke(sessionID, now, revoker, true)
}

// revoke records sessionID's cutoff, counted against revoker when capped.
func (s *AuthorizationService) revoke(sessionID string, now float64, revoker string, capped bool) (cutoff float64, evicted string, err error) {
	r := &s.revocations
	r.mu.Lock()
	defer r.mu.Unlock()
	if r.cutoffs == nil {
		r.cutoffs = map[string]float64{}
		r.revokers = map[string]string{}
		r.byRevoker = map[string][]string{}
	}
	// Order is revocation order, so the stale cutoffs are at the front.
	for len(r.order) > 0 && r.cutoffs[r.order[0]] < now-ShareViewerRevocationTTLSeconds {
		r.dropLocked(r.order[0])
	}
	_, seen := r.cutoffs[sessionID]
	owner, ownerCapped := revoker, capped
	if seen {
		owner, ownerCapped = r.revokers[sessionID]
	}
	r.dropLocked(sessionID)
	if mine := r.byRevoker[revoker]; !seen && capped && len(mine) >= ShareViewerRevocationsPerPrincipalMax {
		evicted = mine[0]
		r.dropLocked(evicted)
	}
	// Nothing was dropped above unless this session or the revoker's own
	// oldest made room, so a refusal leaves the table as it was.
	if !seen && len(r.order) >= ShareViewerRevocationsMax {
		return 0, "", ErrShareViewerRevocationsFull
	}
	r.cutoffs[sessionID] = now
	r.order = append(r.order, sessionID)
	if ownerCapped {
		r.revokers[sessionID] = owner
		r.byRevoker[owner] = append(r.byRevoker[owner], sessionID)
	}
	r.dropSubsumedSubjectsLocked(sessionID, now)
	return now, evicted, nil
}

// ShareViewerRevokedSessions names the sessions holding a cutoff of either
// kind, each once.
func (s *AuthorizationService) ShareViewerRevokedSessions() []string {
	r := &s.revocations
	r.mu.Lock()
	defer r.mu.Unlock()
	held := slices.Clone(r.order)
	for id := range r.subjectsBySession {
		if _, listed := r.cutoffs[id]; !listed {
			held = append(held, id)
		}
	}
	return held
}

// ForgetShareViewers drops sessionID's cutoffs, its subjects' included: the
// session was deleted.
func (s *AuthorizationService) ForgetShareViewers(sessionID string) {
	r := &s.revocations
	r.mu.Lock()
	defer r.mu.Unlock()
	r.dropLocked(sessionID)
	for subject := range r.subjectsBySession[sessionID] {
		r.dropSubjectLocked(subjectKey{sessionID, subject})
	}
}

// ShareViewerRevocation returns the cutoff recorded for sessionID, if any.
func (s *AuthorizationService) ShareViewerRevocation(sessionID string) (float64, bool) {
	r := &s.revocations
	r.mu.Lock()
	defer r.mu.Unlock()
	cutoff, ok := r.cutoffs[sessionID]
	return cutoff, ok
}

// latestCutoff returns the later of sessionID's cutoff and subject's cutoff on
// it, if either is held. Both are read under one acquisition of mu: a
// whole-session revoke records its cutoff and drops the subject cutoffs it
// subsumes in one critical section, so reading them separately could fall
// between the two and see neither, admitting a token both states refuse.
func (r *shareViewerRevocations) latestCutoff(sessionID, subject string) (float64, bool) {
	r.mu.Lock()
	defer r.mu.Unlock()
	cutoff, ok := r.cutoffs[sessionID]
	if subjectCutoff, held := r.subjectCutoffs[subjectKey{sessionID, subject}]; held && (!ok || subjectCutoff > cutoff) {
		cutoff, ok = subjectCutoff, true
	}
	return cutoff, ok
}

// ShareViewerRevoked reports whether p is a share viewer of sessionID whose
// token predates a cutoff: the session's or its own subject's, so the later
// of the two decides. A token without a numeric iat cannot show it postdates
// the cutoff, so it is refused.
func (s *AuthorizationService) ShareViewerRevoked(p *Principal, sessionID string) bool {
	if !IsShareViewer(p, sessionID) {
		return false
	}
	cutoff, ok := s.revocations.latestCutoff(sessionID, p.SubjectID)
	if !ok {
		return false
	}
	issued, ok := issuedAt(p)
	return !ok || issued <= cutoff
}
