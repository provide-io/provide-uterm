//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package hub

import (
	"context"

	cp "github.com/provide-io/provide-uterm/packages/provide-uterm-go/controlplane"
)

// ControlPlaneResumeStore keeps resume tokens where they outlast the server, whose
// monotonic clock does not: each token is measured by the wall there. Port of
// resume.ControlPlaneResumeStore.
type ControlPlaneResumeStore struct {
	plane cp.Engine
	clock Clock
	gen   tokenGen
}

// NewControlPlaneResumeStore keeps the tokens in plane. clock nil selects the real one.
func NewControlPlaneResumeStore(plane cp.Engine, clock Clock) *ControlPlaneResumeStore {
	return &ControlPlaneResumeStore{plane: plane, clock: orDefaultClock(clock), gen: defaultTokenGen}
}

// within has do work on the store, and keeps what it changed if nothing failed. A browser
// that leaves meanwhile does not end it: what it held is noted as it goes.
func (s *ControlPlaneResumeStore) within(ctx context.Context, do func(context.Context, cp.TokenStore) error) error {
	ctx = context.WithoutCancel(ctx)
	tx, err := s.plane.Begin(ctx)
	if err != nil {
		return err
	}
	if err := do(ctx, s.plane.TokenStore(tx)); err != nil {
		_ = tx.Rollback(ctx)
		return err
	}
	return tx.Commit(ctx)
}

// Create mints and keeps a token for holder.
func (s *ControlPlaneResumeStore) Create(ctx context.Context, workerID, role string, ttlS float64, holder string) (string, error) {
	now := s.clock.Wall()
	record := cp.ResumeTokenRecord{
		TokenValue: s.gen(), SessionID: workerID, Role: role, CreatedAt: now, ExpiresAt: now + ttlS,
	}
	if holder != "" {
		record.Holder = cp.Str(holder)
	}
	err := s.within(ctx, func(ctx context.Context, tokens cp.TokenStore) error { return tokens.CreateResumeToken(ctx, record) })
	if err != nil {
		return "", err
	}
	return record.TokenValue, nil
}

// Get looks a token up, and is nil for one that is gone or has expired.
func (s *ControlPlaneResumeStore) Get(ctx context.Context, token string) (session *ResumeSession, err error) {
	err = s.within(ctx, func(ctx context.Context, tokens cp.TokenStore) error {
		record, err := tokens.GetResumeToken(ctx, token)
		session = s.live(record)
		return err
	})
	return session, err
}

// Consume uses a token up: whoever comes second gets nil, as for one that has expired.
func (s *ControlPlaneResumeStore) Consume(ctx context.Context, token string) (session *ResumeSession, err error) {
	err = s.within(ctx, func(ctx context.Context, tokens cp.TokenStore) error {
		record, err := tokens.ConsumeResumeToken(ctx, token, s.clock.Wall())
		session = s.live(record)
		return err
	})
	if err != nil {
		return nil, err // It may be good still, so it was not used.
	}
	return session, nil
}

// live is the session of record by this server's own clock, nil if it has none any more.
func (s *ControlPlaneResumeStore) live(record *cp.ResumeTokenRecord) *ResumeSession {
	now := s.clock.Wall()
	if record == nil || now > record.ExpiresAt {
		return nil
	}
	ahead := s.clock.Monotonic() - now
	return &ResumeSession{
		Token: record.TokenValue, WorkerID: record.SessionID, Role: record.Role,
		CreatedAt: record.CreatedAt + ahead, ExpiresAt: record.ExpiresAt + ahead,
		WasHijackOwner: record.WasHijackOwner, WallCreatedAt: record.CreatedAt, Holder: record.Holder.String,
	}
}

// MarkHijackOwner notes whether the token's browser held the hijack when it went.
func (s *ControlPlaneResumeStore) MarkHijackOwner(ctx context.Context, token string, isOwner bool) error {
	return s.within(ctx, func(ctx context.Context, tokens cp.TokenStore) error {
		record, err := tokens.GetResumeToken(ctx, token)
		if err != nil || record == nil {
			return err
		}
		record.WasHijackOwner = isOwner
		return tokens.CreateResumeToken(ctx, *record)
	})
}

// Revoke ends a token at once.
func (s *ControlPlaneResumeStore) Revoke(ctx context.Context, token string) error {
	return s.within(ctx, func(ctx context.Context, tokens cp.TokenStore) error {
		return tokens.RevokeResumeToken(ctx, token, s.clock.Wall())
	})
}
