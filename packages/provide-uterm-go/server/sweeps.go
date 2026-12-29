//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package server

import (
	"context"
	"os"
	"path/filepath"
	"slices"
	"time"

	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/egress"
	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/withdrawal"
)

// Sweep intervals, matching factory_sweeps.py.
const (
	approvalSweepInterval  = 30 * time.Second
	idleSweepInterval      = 60 * time.Second
	sessionSweepInterval   = 300 * time.Second
	recordingSweepInterval = 300 * time.Second
	tunnelSweepInterval    = 60 * time.Second
)

// StartSweeps launches the background maintenance goroutines. They run until ctx
// is cancelled; Shutdown waits for them via sweepWG. Idempotent.
func (s *Server) StartSweeps(ctx context.Context) {
	s.sweepOnce.Do(func() {
		s.launchSweep(ctx, approvalSweepInterval, s.sweepApprovals)
		s.launchSweep(ctx, idleSweepInterval, s.sweepIdleSessions)
		s.launchSweep(ctx, sessionSweepInterval, s.sweepExpiredSessions)
		s.launchSweep(ctx, tunnelSweepInterval, s.sweepTunnels)
		if s.cfg.Recording.RetentionS > 0 && s.cfg.Recording.StoreType == "local" {
			s.launchSweep(ctx, recordingSweepInterval, s.sweepRecordings)
		}
		if s.deps.Reap != nil {
			s.launchSweep(ctx, time.Duration(s.cfg.ControlPlane.ReapIntervalS)*time.Second, s.reapControlPlane)
		}
		s.startNodeRegistryHeartbeat(ctx)
		if s.logins != nil {
			s.sweepWG.Go(func() { s.logins.KeepRechecking(ctx) })
		}
	})
}

// defaultRegistryHeartbeatInterval applies when no positive
// registry_webhook_interval_s is configured. A var so a test can see the
// fallback cadence fire without waiting a minute.
var defaultRegistryHeartbeatInterval = 60 * time.Second

// startNodeRegistryHeartbeat launches the discovery announcer on the governance-
// configured cadence, but only when a webhook provider is actually configured
// (matching factory_sweeps.node_registry_heartbeat, which returns early for the
// no-op provider). Errors are best-effort — logged and swallowed.
func (s *Server) startNodeRegistryHeartbeat(ctx context.Context) {
	provider := s.buildDiscoveryProvider()
	if _, noop := provider.(NoOpDiscoveryProvider); noop {
		return
	}
	interval := time.Duration(s.cfg.Governance.RegistryWebhookIntervalS * float64(time.Second))
	if interval <= 0 {
		interval = defaultRegistryHeartbeatInterval
	}
	s.launchSweep(ctx, interval, func(ctx context.Context) {
		if err := provider.Announce(ctx, s.nodeStatus(ctx)); err != nil {
			s.logger.Warn("node_registry_heartbeat_failed", "error", egress.ErrorText(err))
		}
	})
}

// sweepTunnels drops expired one-time tunnel invites, and the tokens that expired, but not
// those of a tunnel whose agent is there: it stays until its token is taken back, and that
// is seen by the token being gone. Port of sweep_expired_tunnel_tokens.
func (s *Server) sweepTunnels(context.Context) {
	now := s.clock.Wall()
	s.deps.TunnelStore.SweepExpired(now)
	for id, tokens := range s.deps.TunnelStore.ListTokens() {
		if now <= tokens.ExpiresAt || slices.ContainsFunc(s.visits.Of(id), func(visit *withdrawal.Visit) bool {
			return visit.Door == withdrawal.Agent
		}) {
			continue
		}
		s.deps.TunnelStore.DeleteToken(id)
		s.logger.Info("tunnel_token_expired", "session_id", id, "swept", true)
	}
}

// launchSweep runs fn on a fixed cadence until ctx is done.
func (s *Server) launchSweep(ctx context.Context, interval time.Duration, fn func(context.Context)) {
	s.sweepWG.Add(1)
	go func() {
		defer s.sweepWG.Done()
		ticker := time.NewTicker(interval)
		defer ticker.Stop()
		for {
			select {
			case <-ctx.Done():
				return
			case <-ticker.C:
				fn(ctx)
			}
		}
	}()
}

// sweepApprovals times out pending approvals. Port of sweep_expired_approvals.
func (s *Server) sweepApprovals(context.Context) {
	s.deps.Hub.Approvals.CleanupExpired()
}

// sweepIdleSessions disconnects idle workers. Port of sweep_idle_sessions.
func (s *Server) sweepIdleSessions(ctx context.Context) {
	if s.cfg.SessionIdleTimeoutS <= 0 {
		return
	}
	for _, cand := range s.deps.Hub.GetIdleCandidates(ctx, float64(s.cfg.SessionIdleTimeoutS)) {
		_, _ = s.deps.Hub.DisconnectWorker(ctx, cand.WorkerID)
	}
}

// sweepExpiredSessions deletes stopped sessions past their retention window.
// Port of sweep_expired_sessions.
func (s *Server) sweepExpiredSessions(ctx context.Context) {
	if s.cfg.SessionRetentionS <= 0 {
		return
	}
	retention := float64(s.cfg.SessionRetentionS)
	now := s.clock.Wall()
	for _, it := range s.deps.Registry.ListWithDefinitions(ctx) {
		st := it.Status
		if st == nil || st.LifecycleState != "stopped" || st.StoppedAt == nil {
			continue
		}
		if now-*st.StoppedAt >= retention {
			_ = s.deps.Registry.DeleteSession(ctx, st.SessionID)
		}
	}
}

// sweepRecordings deletes the recordings that were last written to longer ago
// than recording.retention_s, but for those of the sessions that are alive, however
// long they have been silent: a recorder that has the file open would go on writing
// into one that nobody can open. Port of sweep_expired_recordings.
func (s *Server) sweepRecordings(ctx context.Context) {
	now := s.clock.Wall()
	expired := map[string]float64{} // the age of each
	// No directory is one that nothing was recorded into.
	entries, _ := os.ReadDir(s.cfg.Recording.Directory)
	for _, entry := range entries {
		if filepath.Ext(entry.Name()) != ".jsonl" {
			continue
		}
		info, err := os.Stat(filepath.Join(s.cfg.Recording.Directory, entry.Name()))
		if err != nil {
			continue // Gone since it was listed.
		}
		age := now - float64(info.ModTime().UnixNano())/1e9
		if age >= float64(s.cfg.Recording.RetentionS) {
			expired[entry.Name()] = age
		}
	}
	// After the files, so that one which a session begins to write now is not among
	// them. One in "error" is alive too: it is between two attempts to connect.
	for _, it := range s.deps.Registry.ListWithDefinitions(ctx) {
		if it.Status != nil && it.Status.LifecycleState != LifecycleStopped {
			delete(expired, it.Status.SessionID+".jsonl")
		}
	}
	for name, age := range expired {
		path := filepath.Join(s.cfg.Recording.Directory, name)
		if err := os.Remove(path); err != nil {
			s.logger.Error("recording_retention_sweep_error", "path", path, "error", err)
			continue
		}
		s.logger.Info("recording_retention_sweep", "path", path, "age_s", int(age))
	}
}

// reapControlPlane deletes the control-plane rows that expired or were deleted
// longer ago than control_plane.reap_retention_s. Port of
// sweep_control_plane_reap.
func (s *Server) reapControlPlane(ctx context.Context) {
	deleted, err := s.deps.Reap(ctx, s.clock.Wall(), s.cfg.ControlPlane.ReapRetentionS)
	if err != nil {
		s.logger.Error("control_plane_reap_error", "error", err)
	}
	if deleted > 0 {
		s.logger.Info("control_plane_reap", "deleted_rows", deleted)
	}
}
