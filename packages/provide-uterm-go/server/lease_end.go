//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package server

import (
	"context"
	"net/http"

	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/hub"
	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/withdrawal"
)

// The end of a hijack lease that was taken over HTTP: by whoever releases it, or with the
// right to it. Port of bridge/routes/lease_end.py.

// endLease takes lease back and lets the worker go on, unless somebody else holds it. It
// is false if the lease had ended. An error means that the worker was not told; the lease
// has ended all the same, and everybody else is told that.
func (s *Server) endLease(ctx context.Context, workerID string, lease *hub.HijackSession) (bool, error) {
	released, _, err := s.deps.Hub.ReleaseRestHijackAndResume(ctx, workerID, lease.HijackID)
	if !released {
		return false, err
	}
	s.deps.Hub.NotifyHijackChanged(workerID, false, nil)
	s.deps.Hub.Metric("hijack_releases_total", 1)
	_, _ = s.deps.Hub.AppendEventData(ctx, workerID, "hijack_released",
		map[string]any{"hijack_id": lease.HijackID, "owner": lease.Owner})
	_ = s.deps.Hub.BroadcastHijackState(ctx, workerID)
	_ = s.deps.Hub.PruneIfIdle(ctx, workerID)
	return true, err
}

// endWithTheRight has the lease end when whoever took it with r may no longer drive the
// session.
func (s *Server) endWithTheRight(r *http.Request, workerID, hijackID string) {
	for _, other := range s.visits.Of(workerID) {
		if other.Gone != nil && other.Gone() {
			other.Close()
		}
	}
	visit := s.visits.Open(workerID, withdrawal.Lease)
	visit.Gone = func() bool { return !s.deps.Hub.CheckHijackValid(workerID, hijackID) }
	visit.LetIn(withdrawal.Held{Principal: principalOf(r), LeaseID: hijackID})
	go func() {
		select {
		case <-visit.Over():
			return
		case <-visit.Ended():
		}
		defer visit.Close()
		// The request is over, and the lease was not.
		if lease, _ := s.deps.Hub.GetRestSession(context.Background(), workerID, hijackID); lease != nil {
			if _, err := s.endLease(context.Background(), workerID, lease); err != nil {
				s.logger.Warn("lease_end_failed", "worker_id", workerID, "hijack_id", hijackID, "error", err.Error())
			}
		}
	}()
	s.visits.Settle(visit)
	// Something may have changed while the lease was being taken.
	visit.Change()
}

// leaseUsed has the lease last as long as the sign-in of r, if that is a newer one of
// whoever has the lease. The lease is from now on held with all that came with r, which
// was let in to drive the session: a link that came with the sign-in before counts no
// more.
func (s *Server) leaseUsed(r *http.Request, workerID, hijackID string) {
	p := principalOf(r)
	for _, visit := range s.visits.Of(workerID) {
		if held := visit.Held(); held != nil && held.LeaseID == hijackID && p.Outlasts(held.Principal) {
			visit.LetIn(withdrawal.Held{Principal: p, LeaseID: hijackID})
			visit.Change()
		}
	}
}
