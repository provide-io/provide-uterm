//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package server

import (
	"context"
	"crypto/tls"
	"errors"
	"net"
	"net/http"
	"net/url"
	"strconv"
	"strings"
	"time"

	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/egress"
	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/graphical"
	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/gui"
	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/hub"
	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/policy"
	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/serverauth"
	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/vnc"
	"google.golang.org/grpc"
	"google.golang.org/grpc/credentials"
	"google.golang.org/grpc/credentials/insecure"
)

// humanVncServe upgrades the browser WebSocket and proxies RFB via litevirt.
// Overridable in tests so the post-gate success path can be asserted without a
// real ProxyVNC upstream.
var humanVncServe = vnc.ServeHumanRelay

// humanVncDial, when non-nil, replaces dialLitevirtTarget for the human-relay
// route (tests inject a fake ClientConnInterface).
var humanVncDial func(s *Server, w http.ResponseWriter, r *http.Request, target *graphical.Definition) (grpc.ClientConnInterface, string, func() error, bool)

// humanVncRelay is the resolved, pre-upgrade state for GET .../gui/vnc.
type humanVncRelay struct {
	WorkerID      string
	HijackID      string
	SessionID     string // worker session id (same as worker_id)
	LeaseID       string // hijack_id when caller owns the lease; else ""
	PrincipalID   string
	PrincipalRole string
	Target        *graphical.Definition
}

// handleHumanVnc is GET/WS /worker/{worker_id}/hijack/{hijack_id}/gui/vnc —
// the production browser→litevirt human-relay path. All authz/lease/ownership/
// target gates run before WebSocket upgrade so failures return JSON status codes.
func (s *Server) handleHumanVnc(w http.ResponseWriter, r *http.Request) {
	over, stop := s.deps.Hub.Registry.UntilSessionEnds(r.PathValue("worker_id"))
	defer stop()
	relay, ok := s.resolveHumanVnc(w, r)
	if !ok {
		return
	}

	var (
		cc      grpc.ClientConnInterface
		vmName  string
		closeFn func() error
	)
	if humanVncDial != nil {
		cc, vmName, closeFn, ok = humanVncDial(s, w, r, relay.Target)
	} else {
		var conn *grpc.ClientConn
		conn, vmName, ok = s.dialLitevirtTarget(w, r, relay.Target)
		if ok {
			cc = conn
			closeFn = conn.Close
		}
	}
	if !ok {
		return
	}
	if closeFn != nil {
		defer func() { _ = closeFn() }()
	}

	humanVncServe(
		w, r, over, cc, vmName,
		&leasePolicy{hub: s.deps.Hub, workerID: relay.WorkerID},
		relay.SessionID, relay.LeaseID,
		relay.PrincipalID, relay.PrincipalRole,
	)
}

// leasePolicy lets in input for as long as its lease is held, which the relay asks
// for each key, click and paste: the lease may be released, taken over or expire
// while a viewer is there, who goes on watching then. Port of _may_inject.
type leasePolicy struct {
	policy.Strict
	hub      *hub.TermHub
	workerID string
}

func (p *leasePolicy) CanInject(sessionID, leaseID, principalID, principalRole string) error {
	if !p.hub.CheckHijackValid(p.workerID, leaseID) {
		return errors.New(policy.ErrNoActiveLease)
	}
	return p.Strict.CanInject(sessionID, leaseID, principalID, principalRole)
}

// resolveHumanVnc enforces authz, hijack presence, lease ownership, tenant-
// scoped target lookup, and protocol=litevirt. Writes HTTP errors and returns
// ok=false before any WebSocket upgrade attempt.
func (s *Server) resolveHumanVnc(w http.ResponseWriter, r *http.Request) (*humanVncRelay, bool) {
	workerID, hijackID, ok := bridgeParams(w, r, true)
	if !ok {
		return nil, false
	}
	p := principalOf(r)
	if p == nil {
		detailError(w, http.StatusUnauthorized, "authentication required")
		return nil, false
	}
	if !s.authorizeConsole(w, r, workerID) { // as POST gui/attach asks
		return nil, false
	}

	hs, _ := s.deps.Hub.GetRestSession(r.Context(), workerID, hijackID)
	if hs == nil {
		bridgeError(w, http.StatusNotFound, "Invalid or expired hijack session.")
		return nil, false
	}

	// Ownership: another principal holds the lease → 403. Unbound (legacy/empty)
	// AcquiredBy is allowed through for view-only (leaseID stays empty).
	leaseID := ""
	if hs.AcquiredBy != nil && *hs.AcquiredBy != "" {
		if *hs.AcquiredBy != p.SubjectID {
			bridgeError(w, http.StatusForbidden, "hijack lease not owned by caller")
			return nil, false
		}
		leaseID = hijackID
	}

	targetID := strings.TrimSpace(r.URL.Query().Get("target_id"))
	if targetID == "" {
		detailError(w, http.StatusUnprocessableEntity, "target_id is required for human VNC")
		return nil, false
	}

	tenant := ""
	if p.TenantID != nil {
		tenant = *p.TenantID
	}
	scope, scopeOK := graphical.ScopeForTenant(tenant)
	if !scopeOK {
		detailError(w, http.StatusForbidden, "graphical target access denied")
		return nil, false
	}

	target, err := s.deps.GraphicalTargets.Get(scope, targetID)
	if err != nil {
		graphicalRouteError(w, err)
		return nil, false
	}
	if target == nil {
		detailError(w, http.StatusNotFound, "target not found")
		return nil, false
	}

	protocol := strings.ToLower(strings.TrimSpace(target.Protocol))
	if protocol != graphical.ProtocolLitevirt {
		// memory / rfb (and anything else) are not served by ServeHumanRelay.
		detailError(w, http.StatusNotImplemented, "human VNC requires litevirt protocol; got "+protocol)
		return nil, false
	}

	return &humanVncRelay{
		WorkerID:      workerID,
		HijackID:      hijackID,
		SessionID:     workerID,
		LeaseID:       leaseID,
		PrincipalID:   p.SubjectID,
		PrincipalRole: principalPolicyRole(p),
		Target:        target,
	}, true
}

// principalPolicyRole maps RBAC roles onto the policy.Engine role rank string.
func principalPolicyRole(p *serverauth.Principal) string {
	if p == nil {
		return "viewer"
	}
	if p.Roles.Has("admin") {
		return "admin"
	}
	if p.Roles.Has("operator") {
		return "operator"
	}
	return "viewer"
}

// litevirtSession is what buildLitevirtSession drives: the headless AI VNC
// client's handshake loop and readiness wait, plus the GraphicalSession it is
// handed out as.
type litevirtSession interface {
	gui.GraphicalSession
	RunHandshakeAndLoop() error
	WaitReady(ctx context.Context) error
}

// newLitevirtSession builds the AI VNC client; swappable in tests so a loop
// that outlives its cancellation (which a real stream does not do on demand)
// can exercise the bounded drain.
var newLitevirtSession = func(ctx context.Context, cc grpc.ClientConnInterface, vmName string) (litevirtSession, error) {
	return vnc.NewLitevirtAIClient(ctx, cc, vmName)
}

// litevirtDrainTimeout bounds how long a failed handshake waits for its loop
// goroutine to exit.
var litevirtDrainTimeout = time.Second

// dialConsole opens the connection to a graphical console; swappable in tests.
var dialConsole = (&net.Dialer{}).DialContext

// newGRPCClient builds the litevirt client connection; swappable in tests,
// because it cannot fail for an endpoint that was parsed.
var newGRPCClient = grpc.NewClient

// checkedConsoleAddresses passes a console's host through the connector egress
// guard and returns the addresses that were checked, which are the only ones to
// dial. A tenant who can name a target must not be able to name
// 169.254.169.254. block_private_connector_targets stays off by default,
// because reaching an internal console is the point; cloud metadata is refused
// either way. On refusal it writes the HTTP error and returns ok=false.
func (s *Server) checkedConsoleAddresses(
	w http.ResponseWriter, r *http.Request, target *graphical.Definition, host string,
) ([]string, bool) {
	guard := s.egress
	if guard == nil {
		guard = NewEgressGuard(nil, nil)
	}
	blockPrivate := s.cfg != nil && s.cfg.Security.BlockPrivateConnectorTargets
	addresses, err := guard.checkedConnectorAddresses(r.Context(), host, blockPrivate)
	if err != nil {
		s.logger.Info("gui_attach_egress_blocked", "target", target.TargetID, "host", host, "reason", err.Error())
		detailError(w, http.StatusForbidden, attachEgressRefused)
		return nil, false
	}
	return addresses, true
}

// dialLitevirtTarget dials a registry-backed litevirt gRPC endpoint after the
// same egress-guard + TLS policy used by buildLitevirtSession / handleGUIAttach.
// On failure it writes the HTTP error and returns ok=false.
func (s *Server) dialLitevirtTarget(
	w http.ResponseWriter, r *http.Request, target *graphical.Definition,
) (*grpc.ClientConn, string, bool) {
	vmName, _ := target.Config["vm_name"].(string)
	host, port, err := graphical.ParseLitevirtEndpoint(target.Endpoint)
	if err != nil {
		detailError(w, http.StatusForbidden, "invalid endpoint: "+err.Error())
		return nil, "", false
	}
	addresses, ok := s.checkedConsoleAddresses(w, r, target, host)
	if !ok {
		return nil, "", false
	}

	transport := credentials.NewTLS(&tls.Config{MinVersion: tls.VersionTLS12})
	if insecureNoTLS, _ := target.Config["insecure_no_tls"].(bool); insecureNoTLS {
		for _, address := range addresses {
			if !egress.ParseIP(address).IsLoopback() {
				detailError(w, http.StatusForbidden, "insecure_no_tls only allowed for loopback endpoints")
				return nil, "", false
			}
		}
		transport = insecure.NewCredentials()
	}
	// passthrough: gRPC's own resolver would look the name up a second time. The
	// TLS server name stays that of the endpoint.
	endpoint := net.JoinHostPort(host, strconv.Itoa(port))
	cc, err := newGRPCClient("passthrough:///"+url.PathEscape(endpoint),
		grpc.WithTransportCredentials(transport),
		grpc.WithNoProxy(),
		grpc.WithContextDialer(func(ctx context.Context, address string) (net.Conn, error) {
			return egress.DialFirst(ctx, dialConsole, "tcp", address, addresses, rfbDialTimeout)
		}))
	if err != nil {
		s.logger.Info("gui_attach_litevirt_failed", "target", target.TargetID, "error", err.Error())
		detailError(w, http.StatusInternalServerError, attachLitevirtFailed)
		return nil, "", false
	}
	return cc, vmName, true
}
