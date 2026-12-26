//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package server

import (
	"context"
	"crypto/tls"
	"errors"
	"io"
	"net"
	"net/http"
	"net/url"
	"strconv"
	"strings"
	"time"

	"github.com/coder/websocket"
	"google.golang.org/grpc"
	"google.golang.org/grpc/credentials"
	"google.golang.org/grpc/credentials/insecure"

	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/egress"
	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/graphical"
	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/gui"
	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/hub"
	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/policy"
	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/serverauth"
	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/vnc"
	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/withdrawal"
)

// What the VNC socket is closed with. The page cannot read the HTTP status of a
// refused upgrade, so the socket is accepted first and closed with the reason.
const (
	vncNoRights   = "insufficient privileges"
	vncNoLease    = "invalid or expired hijack session"
	vncNotHis     = "hijack lease not owned by caller"
	vncNoUpstream = "upstream unavailable"
)

// humanVncDial opens the console of a target for a person; swappable in tests.
var humanVncDial = func(ctx context.Context, s *Server, target *graphical.Definition) (vnc.HumanConsole, *consoleRefusal) {
	if target.Protocol == graphical.ProtocolRfb {
		console, refused := s.dialRfbTarget(ctx, target)
		if refused != nil {
			return nil, refused
		}
		return console, nil
	}
	conn, vmName, refused := s.dialLitevirtTarget(ctx, target)
	if refused != nil {
		return nil, refused
	}
	console, err := vnc.OpenLitevirtConsole(ctx, conn, vmName)
	if err != nil {
		_ = conn.Close()
		return nil, &consoleRefusal{http.StatusBadGateway, err.Error()}
	}
	return &litevirtScreen{console, conn}, nil
}

// litevirtScreen is a console of litevirt's with a connection of its own.
type litevirtScreen struct {
	vnc.HumanConsole
	conn io.Closer
}

func (l *litevirtScreen) Close() error {
	return errors.Join(l.HumanConsole.Close(), l.conn.Close())
}

// handleHumanVnc is the socket /worker/{worker_id}/hijack/{hijack_id}/gui/vnc, over
// which a person sees and drives a console. Nothing is dialled before all said yes.
// Port of ws_gui_vnc.
func (s *Server) handleHumanVnc(w http.ResponseWriter, r *http.Request) {
	workerID, hijackID, ok := bridgeParams(w, r, true)
	if !ok {
		return
	}
	over, stop := s.deps.Hub.Registry.UntilSessionEnds(workerID)
	defer stop()
	visit := s.visits.Open(workerID, withdrawal.Console)
	defer visit.Close()
	// Without other options it takes the pages of its own origin only.
	viewer, handled, err := s.sockets.Accept(w, r, &websocket.AcceptOptions{CompressionMode: websocket.CompressionDisabled})
	if err != nil {
		return // it has answered
	}
	defer handled()
	p := principalOf(r)
	if reason := s.refusesVnc(r.Context(), p, workerID, hijackID); reason != "" {
		s.logger.Info("gui_vnc_denied", "worker_id", workerID, "hijack_id", hijackID, "reason", reason)
		_ = viewer.Close(websocket.StatusPolicyViolation, reason)
		return
	}
	visit.LetIn(withdrawal.Held{Principal: p})
	s.visits.Settle(visit)
	notReached := func() {
		code, why := websocket.StatusTryAgainLater, vncNoUpstream
		if end := visit.End(); end != nil {
			code, why = websocket.StatusCode(end.Code), end.Reason
		}
		_ = viewer.Close(code, why)
	}
	ctx, cancel := untilEnded(r.Context(), visit)
	defer cancel()
	targetID := strings.TrimSpace(r.URL.Query().Get("target_id"))
	target, err := s.humanVncTarget(p, targetID)
	if err != nil {
		s.logger.Info("gui_vnc_no_target", "worker_id", workerID, "target_id", targetID, "error", err.Error())
		notReached()
		return
	}
	late := time.AfterFunc(attachLimit, cancel) // the console is read under ctx afterwards, too
	console, refused := humanVncDial(ctx, s, target)
	late.Stop()
	if refused != nil {
		s.logger.Info("gui_vnc_upstream_unavailable", "worker_id", workerID, "target_id", targetID, "error", refused.detail)
		notReached()
		return
	}
	vnc.ServeHumanRelay(
		r.Context(), viewer, over, visit, console,
		&leasePolicy{hub: s.deps.Hub, workerID: workerID},
		workerID, hijackID, p.SubjectID, principalPolicyRole(p),
	)
}

// refusesVnc is why p gets no console of the session with this lease, or nothing.
// The lease does not stand for the right to attach one, for it outlives the right
// that it was taken by. Port of check_vnc_relay_authz.
func (s *Server) refusesVnc(ctx context.Context, p *serverauth.Principal, workerID, hijackID string) string {
	// The lease is looked up last: a policy service may take its time.
	mayAttach := s.deps.Authz.HasCapability(p, "graphical.session.attach")
	if mayAttach {
		session, known := s.deps.Registry.GetDefinition(ctx, workerID)
		mayAttach = known && s.deps.Authz.CanDriveSession(p, session, "session.control.hijack")
	}
	lease, _ := s.deps.Hub.GetRestSession(ctx, workerID, hijackID)
	switch {
	case principalPolicyRole(p) == "viewer":
		return vncNoRights
	case lease == nil:
		return vncNoLease
	case lease.AcquiredBy != nil && *lease.AcquiredBy != identityOf(p):
		return vncNotHis
	case !mayAttach:
		return vncNoRights
	}
	return ""
}

// humanVncTarget looks up the target of that id in p's tenant, which has to be of a
// protocol that people are connected with.
func (s *Server) humanVncTarget(p *serverauth.Principal, targetID string) (*graphical.Definition, error) {
	tenant := ""
	if p.TenantID != nil {
		tenant = *p.TenantID
	}
	scope, scoped := graphical.ScopeForTenant(tenant)
	if !scoped {
		return nil, errors.New("the caller has no tenant")
	}
	target, err := s.deps.GraphicalTargets.Get(scope, targetID)
	switch {
	case err != nil:
		return nil, err
	case target == nil:
		return nil, errors.New("there is no such target")
	case target.Protocol != graphical.ProtocolRfb && target.Protocol != graphical.ProtocolLitevirt:
		return nil, errors.New("the target has no console for a person")
	}
	return target, nil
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

// principalPolicyRole maps RBAC roles onto the policy.Engine role rank string.
func principalPolicyRole(p *serverauth.Principal) string {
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

// consoleRefusal is why a console is not opened, as POST gui/attach answers it.
type consoleRefusal struct {
	status int
	detail string
}

// checkedConsoleAddresses passes a console's host through the connector egress
// guard and returns the addresses that were checked, which are the only ones to
// dial. A tenant who can name a target must not be able to name
// 169.254.169.254. block_private_connector_targets stays off by default,
// because reaching an internal console is the point; cloud metadata is refused
// either way.
func (s *Server) checkedConsoleAddresses(
	ctx context.Context, target *graphical.Definition, host string,
) ([]string, *consoleRefusal) {
	guard := s.egress
	if guard == nil {
		guard = NewEgressGuard(nil, nil)
	}
	blockPrivate := s.cfg != nil && s.cfg.Security.BlockPrivateConnectorTargets
	addresses, err := guard.checkedConnectorAddresses(ctx, host, blockPrivate)
	if err != nil {
		s.logger.Info("gui_attach_egress_blocked", "target", target.TargetID, "host", host, "reason", err.Error())
		return nil, &consoleRefusal{http.StatusForbidden, attachEgressRefused}
	}
	return addresses, nil
}

// dialLitevirtTarget dials a registry-backed litevirt gRPC endpoint after the
// egress-guard + TLS policy, for an attach as for a person.
func (s *Server) dialLitevirtTarget(ctx context.Context, target *graphical.Definition) (*grpc.ClientConn, string, *consoleRefusal) {
	vmName, _ := target.Config["vm_name"].(string)
	host, port, err := graphical.ParseLitevirtEndpoint(target.Endpoint)
	if err != nil {
		return nil, "", &consoleRefusal{http.StatusForbidden, "invalid endpoint: " + err.Error()}
	}
	addresses, refused := s.checkedConsoleAddresses(ctx, target, host)
	if refused != nil {
		return nil, "", refused
	}

	transport := credentials.NewTLS(&tls.Config{MinVersion: tls.VersionTLS12})
	if insecureNoTLS, _ := target.Config["insecure_no_tls"].(bool); insecureNoTLS {
		for _, address := range addresses {
			if !egress.ParseIP(address).IsLoopback() {
				s.logger.Info("gui_attach_egress_blocked", "target", target.TargetID, "host", host, "reason", "insecure_no_tls is only for a host that is this machine")
				return nil, "", &consoleRefusal{http.StatusForbidden, attachEgressRefused}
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
			return egress.DialFirst(ctx, dialConsole, "tcp", address, addresses, consoleDialTimeout)
		}))
	if err != nil {
		s.logger.Info("gui_attach_litevirt_failed", "target", target.TargetID, "error", err.Error())
		return nil, "", &consoleRefusal{http.StatusInternalServerError, attachLitevirtFailed}
	}
	return cc, vmName, nil
}
