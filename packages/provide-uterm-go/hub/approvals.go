//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package hub

import (
	"slices"
	"sync"
)

// ApprovalStatus is the lifecycle state of an approval request. Port of
// provide.uterm.server.bridge.hub.approvals.ApprovalStatus.
type ApprovalStatus string

// Approval statuses.
const (
	ApprovalPending  ApprovalStatus = "pending"
	ApprovalApproved ApprovalStatus = "approved"
	ApprovalRejected ApprovalStatus = "rejected"
	ApprovalTimeout  ApprovalStatus = "timeout"
	ApprovalRefused  ApprovalStatus = "refused"
)

// ApprovalRequest is a held command awaiting an approve/reject decision. Port
// of the Python ApprovalRequest dataclass.
type ApprovalRequest struct {
	ID          string
	WorkerID    string
	SubmitterID string
	// SubmitterTenantID goes with SubmitterID: a name means somebody within their
	// tenant alone.
	SubmitterTenantID *string
	Command           string
	Status            ApprovalStatus
	CreatedAt         float64
	ExpiresAt         float64
	GroupID           *string
	IsFanout          bool
	// WorkerIDs are the sessions a held fan-out would type in.
	WorkerIDs []string
	// Revision is an opaque store-assigned identity. It distinguishes records
	// when a pruned caller-controlled ID is later reused.
	Revision uint64
	// OriginBrowser and OriginGeneration are internal capability-fence data.
	// They are intentionally absent from approval route serialization.
	OriginBrowser    BrowserConn
	OriginGeneration uint64
	// RESTHijackID is the lease a command came from that no browser typed; it is
	// delivered under that lease or not at all.
	RESTHijackID string
	// Held is what the fan-out controller needs to send the command it held.
	Held any
}

// approvalPruneTTL is how long a terminal-state request lingers past its
// expiry before being pruned. Mirrors the Python PRUNE_TTL (1 hour).
const approvalPruneTTL = 3600.0

// InMemoryApprovalStore is an in-memory store for approval requests. Port of
// provide.uterm.server.bridge.hub.approvals.InMemoryApprovalStore.
//
// A mutex makes the check-then-set Resolve/Claim and the CleanupExpired scan
// safe against concurrent mutation. OnExpired, if set, is invoked (outside the
// lock) once for every request that times out.
type InMemoryApprovalStore struct {
	mu       sync.Mutex
	requests map[string]*ApprovalRequest
	clock    Clock
	nextRev  uint64
	// expired holds the requests that timed out and were not yet reported.
	expired []*ApprovalRequest

	// OnExpired is given a copy of each request that timed out, by
	// NotifyExpired. It runs outside the lock.
	OnExpired func(*ApprovalRequest)
}

// NewInMemoryApprovalStore builds an empty store. clock supplies the wall
// clock used by CleanupExpired; nil selects the real clock.
func NewInMemoryApprovalStore(clock Clock) *InMemoryApprovalStore {
	return &InMemoryApprovalStore{
		requests: map[string]*ApprovalRequest{},
		clock:    orDefaultClock(clock),
	}
}

// Add inserts a copied request, rejecting duplicate IDs so a stale resolver
// can never claim a different request through identifier reuse.
func (s *InMemoryApprovalStore) Add(req *ApprovalRequest) bool {
	s.mu.Lock()
	defer s.mu.Unlock()
	if _, exists := s.requests[req.ID]; exists {
		return false
	}
	s.nextRev++
	stored := cloneApprovalRequest(req)
	stored.Revision = s.nextRev
	s.requests[req.ID] = stored
	return true
}

// Get returns the request for requestID, or nil if unknown.
func (s *InMemoryApprovalStore) Get(requestID string) *ApprovalRequest {
	s.mu.Lock()
	defer s.mu.Unlock()
	return cloneApprovalRequest(s.requests[requestID])
}

func cloneApprovalRequest(req *ApprovalRequest) *ApprovalRequest {
	if req == nil {
		return nil
	}
	copy := *req
	if req.GroupID != nil {
		groupID := *req.GroupID
		copy.GroupID = &groupID
	}
	copy.WorkerIDs = slices.Clone(req.WorkerIDs)
	return &copy
}

// ClaimRevision atomically transitions a PENDING request to status, returning
// true only for the caller that performs the transition (so a held command is
// injected exactly once under concurrent approve/reject). A request whose time
// is up is timed out instead, whether or not a sweep has come by.
func (s *InMemoryApprovalStore) ClaimRevision(requestID string, revision uint64, status ApprovalStatus) bool {
	s.mu.Lock()
	defer s.mu.Unlock()
	req, ok := s.requests[requestID]
	if !ok || req.Revision != revision || req.Status != ApprovalPending {
		return false
	}
	if req.ExpiresAt <= s.clock.Wall() {
		s.expireLocked(req)
		return false
	}
	req.Status = status
	return true
}

// SetStatus records the terminal outcome after the one-shot claim has won.
func (s *InMemoryApprovalStore) SetStatusRevision(requestID string, revision uint64, status ApprovalStatus) bool {
	s.mu.Lock()
	defer s.mu.Unlock()
	if req := s.requests[requestID]; req != nil && req.Revision == revision {
		req.Status = status
		return true
	}
	return false
}

// expireLocked times req out and queues it for NotifyExpired. The caller holds
// the lock.
func (s *InMemoryApprovalStore) expireLocked(req *ApprovalRequest) {
	req.Status = ApprovalTimeout
	s.expired = append(s.expired, cloneApprovalRequest(req))
}

// CleanupExpired times out PENDING requests past their expiry, prunes
// terminal-state requests that expired more than approvalPruneTTL ago, and
// reports what timed out.
func (s *InMemoryApprovalStore) CleanupExpired() {
	now := s.clock.Wall()

	s.mu.Lock()
	for reqID, req := range s.requests {
		switch {
		case req.Status == ApprovalPending && req.ExpiresAt < now:
			s.expireLocked(req)
		case req.Status != ApprovalPending && (req.ExpiresAt+approvalPruneTTL) < now:
			delete(s.requests, reqID)
		}
	}
	s.mu.Unlock()

	s.NotifyExpired()
}

// NotifyExpired reports each request that timed out to OnExpired exactly once,
// outside the lock. Port of notify_expired.
func (s *InMemoryApprovalStore) NotifyExpired() {
	s.mu.Lock()
	expired := s.expired
	s.expired = nil
	s.mu.Unlock()

	if s.OnExpired != nil {
		for _, req := range expired {
			s.OnExpired(req)
		}
	}
}
