//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package tunnel

import (
	"encoding/json"
	"maps"
	"slices"
	"testing"

	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/sharedcorpus"
)

// TestTokenHashCorpus replays tokenhash_golden.
func TestTokenHashCorpus(t *testing.T) {
	type digest struct{ Input, Hex string }
	var corpus struct {
		Length       int `json:"digest_hex_length"`
		Digests      []digest
		StoreDigests []digest `json:"store_digests"`
		Verified     []struct {
			Name, Plain, Stored string
			Result              bool
		} `json:"verifications"`
	}
	sharedcorpus.Read(t, "tokenhash", &corpus)
	for _, row := range corpus.Digests {
		if row.Input == "" {
			continue // that is what the hash makes of nothing; what is stored of no token is below
		}
		if got := HashToken(row.Input); got != row.Hex || len(got) != corpus.Length {
			t.Errorf("%.20q: %s", row.Input, got)
		}
	}
	for _, row := range corpus.StoreDigests {
		sharedcorpus.Same(t, "stored", HashToken(row.Input), row.Hex)
	}
	for _, row := range corpus.Verified {
		sharedcorpus.Same(t, row.Name, VerifyToken(row.Plain, row.Stored), row.Result)
	}
}

// storedInvite is an invite as the reference keeps it.
type storedInvite struct {
	SessionID   *string `json:"session_id"`
	Role        *string `json:"role"`
	TunnelToken *string `json:"tunnel_token"`
	ExpiresAt   any     `json:"expires_at"`
	IssuedIP    *string `json:"issued_ip"`
}

func orEmpty(text *string) string {
	if text == nil {
		return ""
	}
	return *text
}

// record is what is kept here, which has a time or none: none is long ago.
func (s storedInvite) record() inviteRecord {
	at, _ := s.ExpiresAt.(float64)
	return inviteRecord{
		sessionID: orEmpty(s.SessionID), role: Role(orEmpty(s.Role)), tunnelToken: orEmpty(s.TunnelToken),
		expiresAt: at, issuedIP: s.IssuedIP,
	}
}

func told(invite *Invite) any {
	if invite == nil {
		return nil
	}
	return map[string]any{
		"session_id": invite.SessionID, "role": invite.Role, "tunnel_token": invite.TunnelToken,
		"expires_at": invite.ExpiresAt, "issued_ip": invite.IssuedIP,
	}
}

// TestInvitesCorpus replays tunnelinvites_golden, but for its section doors, which is in
// the package server.
func TestInvitesCorpus(t *testing.T) {
	var corpus struct {
		TTL    float64 `json:"invite_ttl_s"`
		Now    float64
		Hashed []struct{ Name, Plain, Hash string }
		Verify []struct {
			Name, Plain string
			StoredHash  string `json:"stored_hash"`
			Matches     bool
		} `json:"verified"`
		Issued []struct {
			Name      string
			ExpiresAt float64 `json:"tunnel_expires_at"`
			Length    int     `json:"invite_length"`
			Entries   []any
		}
		Consumed []struct {
			Name, Offered string
			Stored        json.RawMessage
			SessionID     string `json:"session_id"`
			Now           float64
			Consumed      any
			Again         bool     `json:"second_attempt_consumed"`
			Remaining     []string `json:"remaining_keys"`
		}
		Swept, Discarded struct {
			Remaining []string `json:"remaining_keys"`
		}
		Matches []struct {
			Name        string
			TunnelToken string `json:"tunnel_token"`
			TokenHash   string `json:"token_hash"`
			Matches     bool
		} `json:"matches_token_hash"`
	}
	sharedcorpus.Read(t, "tunnelinvites", &corpus)
	if corpus.TTL != InviteTTLS {
		t.Errorf("they live for %v", corpus.TTL)
	}
	for _, row := range corpus.Hashed {
		sharedcorpus.Same(t, row.Name, HashToken(row.Plain), row.Hash)
	}
	for _, row := range corpus.Verify {
		sharedcorpus.Same(t, row.Name, VerifyToken(row.Plain, row.StoredHash), row.Matches)
	}
	for _, row := range corpus.Matches {
		sharedcorpus.Same(t, row.Name, InviteMatchesTokenHash(&Invite{TunnelToken: row.TunnelToken}, row.TokenHash), row.Matches)
	}
	address := "203.0.113.7"
	for _, row := range corpus.Issued {
		s := NewMemStore()
		share, control := s.IssueInvites("sess-1", "share-token", "control-token", row.ExpiresAt, corpus.Now, &address)
		entries := []any{}
		for _, invite := range []string{control, share} { // by the names of their roles
			one, kept := s.invites[HashToken(invite)]
			if !kept || len(invite) != row.Length {
				t.Errorf("%s: %q is kept: %t", row.Name, invite, kept)
			}
			entries = append(entries, map[string]any{
				"session_id": one.sessionID, "role": one.role, "tunnel_token": one.tunnelToken,
				"expires_at": one.expiresAt, "issued_ip": one.issuedIP,
			})
		}
		if len(s.invites) != 2 {
			t.Errorf("%s: %d are kept", row.Name, len(s.invites))
		}
		sharedcorpus.Same(t, row.Name, entries, row.Entries)
	}
	keys := func(s *MemStore) []string { return slices.Sorted(maps.Keys(s.invites)) }
	for _, row := range corpus.Consumed {
		if row.Name == "an invite whose token is null" {
			continue // the reference makes a token of the word None
		}
		s := NewMemStore()
		if string(row.Stored) != "null" {
			var stored storedInvite
			if err := json.Unmarshal(row.Stored, &stored); err != nil {
				t.Fatal(err)
			}
			s.invites[HashToken("invite-1")] = stored.record()
		}
		s.invites[HashToken("other-invite")] = inviteRecord{sessionID: "sess-9"}
		first := told(s.ConsumeInvite(row.Offered, row.SessionID, row.Now))
		again := s.ConsumeInvite(row.Offered, row.SessionID, row.Now) != nil
		sharedcorpus.Same(t, row.Name, []any{first, again, keys(s)}, []any{row.Consumed, row.Again, row.Remaining})
	}

	s := NewMemStore()
	s.invites = map[string]inviteRecord{
		"live": {expiresAt: corpus.Now + 60}, "at-the-instant": {expiresAt: corpus.Now}, "expired": {expiresAt: corpus.Now - 1},
	}
	s.SweepExpired(corpus.Now)
	// The other two that stay there have a time that cannot be kept here.
	mine := slices.DeleteFunc(corpus.Swept.Remaining, func(key string) bool { return key == "no-expiry" || key == "expiry-not-a-number" })
	sharedcorpus.Same(t, "swept", keys(s), mine)
	s.invites = map[string]inviteRecord{
		"one": {sessionID: "sess-1", role: RoleViewer}, "two": {sessionID: "sess-1", role: RoleOperator},
		"other": {sessionID: "sess-2"}, "unnamed": {},
	}
	s.DiscardInvitesForSession("sess-1")
	sharedcorpus.Same(t, "discarded", keys(s), corpus.Discarded.Remaining)
}
