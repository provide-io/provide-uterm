//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package server

import (
	"context"
	"errors"
	"log/slog"
	"net"
	"net/http"
	"os"
	"regexp"
	"strconv"
	"strings"
	"sync"
	"sync/atomic"
	"time"

	ptel "github.com/provide-io/provide-telemetry/go"

	uterm "github.com/provide-io/provide-uterm/packages/provide-uterm-go"
	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/audit"
	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/bodylimit"
	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/capturestate"
	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/controlplane"
	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/deckmux"
	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/fanout"
	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/gatewaylogin"
	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/graphical"
	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/hub"
	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/internal/diagnostics"
	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/recording"
	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/routetable"
	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/serverauth"
	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/serverconfig"
	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/tunnel"
	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/webserver"
	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/withdrawal"
)

// WebhookManager is the optional session-webhook surface. When nil, the webhook
// routes return 503 (matching the Python "webhook manager not available"
// branch). It is defined as an interface because the manager itself is not part
// of this HTTP layer.
type WebhookManager interface {
	ValidateURL(url string) error
	ValidatePattern(pattern string) error
	// Register adds a webhook. view is how whoever registers it may see the
	// session's events, pattern included; nil when no output policy applies.
	Register(sessionID, url string, eventTypes []string, pattern, secret string, view *hub.EventView) (map[string]any, error)
	ListWebhooks(sessionID string) []map[string]any
	GetWebhook(webhookID string) (map[string]any, bool)
	Unregister(webhookID string) bool
}

// Deps is the dependency bundle the CLI assembles and hands to [New]. Hub,
// Auth, Authz, Config and Registry are required; the rest are optional (nil
// disables the corresponding routes / uses a default).
type Deps struct {
	// Hub is the composed TermHub (leases, routing, presence, I/O). Required.
	Hub *hub.TermHub
	// Auth resolves a principal from a request. Required.
	Auth serverauth.Authenticator
	// Authz makes RBAC decisions. Required.
	Authz *serverauth.AuthorizationService
	// Config is the loaded server config. Required.
	Config *serverconfig.UtermServerConfig
	// Registry is the session-management surface. Required.
	Registry SessionRegistry
	// TunnelStore backs the tunnel invite/token lifecycle routes (POST
	// /api/tunnels, token rotate/revoke, the /s/{id} share consumer). nil → a
	// fresh in-memory store is created in New.
	TunnelStore tunnel.Store
	// APIKeys backs the /api/keys routes. nil → routes report keys disabled.
	APIKeys *serverauth.ApiKeyStore
	// GraphicalTargets backs the /api/graphical-targets routes. nil → a fresh
	// empty in-memory registry (matching the C# ServerDeps default).
	GraphicalTargets graphical.Registry
	// Profiles backs the /api/profiles routes. nil → those routes are 503.
	Profiles ProfileStore
	// Webhooks backs the session-webhook routes. nil → 503.
	Webhooks WebhookManager
	// Egress is the SSRF guard of the outbound connections the routes and the
	// discovery heartbeat make, and holds the egress proxy. nil → one with the
	// defaults, which has no proxy.
	Egress *EgressGuard
	// Recording backs the /api/sessions/{id}/recording routes (meta, entries,
	// download). nil → a NullStore (recording reported unavailable/empty).
	Recording recording.Store
	// CaptureState backs /api/previous-sessions ([session_persistence]). nil
	// → none are kept, and the routes list none.
	CaptureState *capturestate.Store
	// Audit records what is done through the routes. nil → into Logger alone.
	Audit *audit.Trail
	// Metrics is the shared counter map. nil → a fresh one. For hub counters to
	// appear in /api/metrics, the CLI must pass this same instance as the hub's
	// OnMetric sink.
	Metrics *Metrics
	// Clock must be the SAME clock the hub was built with, so monotonic lease
	// timestamps convert to wall-clock consistently. nil → a real clock.
	Clock hub.Clock
	// Version is reported by /api/health. Empty → "0.0.0-dev".
	Version string
	// FrontendDir, when set, is served as static assets at Config.UI.AssetsPath.
	FrontendDir string
	// Logger is the base structured logger. nil → the telemetry logger.
	Logger *slog.Logger
	// ControlPlane holds the SSH keys that people log in with through one of
	// Config.Auth.Gateways. nil → one in memory.
	ControlPlane controlplane.Engine
	// Reap deletes the control-plane rows that ended longer than retentionS
	// before now, and says how many. nil → nothing to delete.
	Reap func(ctx context.Context, now float64, retentionS int) (int, error)
	// OnStarted is everything that has to happen once the server is listening
	// but before it serves its first request — in practice, bringing up the
	// auto_start sessions. Keeping it here is what stops the two ways of
	// starting a server (Run for the CLI, Serve for an already-bound listener)
	// from drifting apart, which is how the live-conformance server came to
	// have no boot step at all. nil → nothing to do.
	//
	// It runs on an already-bound listener, so a client that connects first
	// simply waits in the accept backlog and sees a settled server. A hook that
	// overruns OnStartedTimeout is left to finish in the background rather than
	// holding the server closed — one connector that will not dial must not
	// keep every other route unanswered.
	OnStarted func(context.Context)
	// BrowserSetupHook runs after browser registration but before the handshake.
	// It is primarily an integration seam for proving setup rollback; failure
	// closes the socket and releases the just-consumed quota slot.
	BrowserSetupHook func() error
	// LoginTickets backs the one-time loopback login ticket endpoints
	// (/auth/ticket and /app/?ticket=...). nil → a fresh default store is
	// created in New.
	LoginTickets *LoginTicketStore
}

// OnStartedTimeout bounds how long [Server.Serve] waits for Deps.OnStarted
// before it starts accepting regardless.
const OnStartedTimeout = 10 * time.Second

// Server is the assembled HTTP/WebSocket server. Construct it with [New].
type Server struct {
	deps    Deps
	cfg     *serverconfig.UtermServerConfig
	metrics *Metrics
	clock   hub.Clock
	logger  *slog.Logger
	handler http.Handler
	routes  *routetable.Table

	// ui renders the HTML dashboard/session pages, caching the built-frontend
	// Vite + vanilla manifests. Built in registerPageRoutes from deps.FrontendDir.
	ui *uiManifests

	// visits is what is open with a right, and ends with it (open_doors.go).
	visits *withdrawal.Visits

	// browserPaces are how far the browsers of each session are behind
	// (browser_outbox.go).
	browserPaces sessionPaces

	// browserCloseGraceOverride, when non-zero, replaces the default grace a
	// browser socket's Close waits on its peer (ws_conn.go).
	// hijackCleanupInterval, when non-zero, replaces the one-second period of
	// periodicHijackCleanup.
	// Both are zero in production. They let a test shorten a real wait on one
	// server without writing a package variable that handlers of other servers
	// still read.
	browserCloseGraceOverride time.Duration
	hijackCleanupInterval     time.Duration

	ready     atomic.Bool
	startTime float64

	allowedOrigins map[string]struct{}
	originWildcard bool

	httpSrv *webserver.Server
	sockets webserver.Sockets
	// shutdownLimit is how long Shutdown waits for what is open; a test makes it shorter.
	shutdownLimit time.Duration

	sweepWG   sync.WaitGroup
	sweepOnce sync.Once

	// DeckMux collaborative-presence service, lazily built on first browser
	// connect (see (*Server).deck) and wired to the hub browser broadcast.
	turns        deckTurns
	deckOnce     sync.Once
	deckPresence *deckmux.DeckMuxPresence

	// fanout is the fan-out controller backing the /api/fanout routes, the
	// browser-WS fanout_send message, and (via those REST routes) the MCP
	// fanout_group_create / fanout_send tools. Always constructed (the Python
	// factory always wires fan_out_controller).
	fanout *fanout.Controller

	// egress is the SSRF / DNS-rebinding guard shared by the discovery + PAM
	// relay webhook announcers (port of provide.uterm.server.egress). Always
	// constructed with the default (real DNS) resolver + the server clock.
	egress *EgressGuard

	// logins are the people who come through an SSH gateway; nil without one.
	logins *gatewaylogin.Logins

	// sharePatterns are the paths that a session's share cookie is good for.
	sharePatterns []*regexp.Regexp

	// configuredAt is when each session of the configuration was made, which is with
	// this server.
	configuredAt map[string]time.Time
	// loginTickets is the bounded, single-use loopback login ticket store.
	loginTickets *LoginTicketStore
}

// fanoutAuthorizer adapts the server's current registry and authorization
// service to the controller-owned, per-dispatch security boundary.
type fanoutAuthorizer struct {
	registry SessionRegistry
	authz    *serverauth.AuthorizationService
}

func (a fanoutAuthorizer) IsGlobalAdmin(p *serverauth.Principal) bool {
	return p != nil && a.authz != nil && a.authz.IsAdmin(p)
}

func (a fanoutAuthorizer) CanReadMember(ctx context.Context, p *serverauth.Principal, workerID string) bool {
	if p == nil || a.registry == nil || a.authz == nil {
		return false
	}
	definition, ok := a.registry.GetDefinition(ctx, workerID)
	return ok && a.authz.Belongs(p, definition) && a.authz.CanReadSession(p, definition)
}

// New assembles a Server from deps. It validates required dependencies, builds
// the route mux and middleware chain, and precomputes the allowed-origin set.
// It does not bind a socket or start sweeps — use [Server.Run] (or
// [Server.Handler] for in-process tests).
func New(deps Deps) (*Server, error) {
	switch {
	case deps.Hub == nil:
		return nil, errors.New("server.New: Hub is required")
	case deps.Auth == nil:
		return nil, errors.New("server.New: Auth is required")
	case deps.Authz == nil:
		return nil, errors.New("server.New: Authz is required")
	case deps.Config == nil:
		return nil, errors.New("server.New: Config is required")
	case deps.Registry == nil:
		return nil, errors.New("server.New: Registry is required")
	}
	if deps.Metrics == nil {
		deps.Metrics = NewMetrics()
	}
	if deps.Clock == nil {
		deps.Clock = hub.NewRealClock()
	}
	if deps.Version == "" {
		deps.Version = uterm.Version
	}
	if deps.Logger == nil {
		deps.Logger = ptel.GetLogger(context.Background(), "provide.uterm.server")
	}
	if deps.Audit == nil {
		deps.Audit = audit.NewTrail(deps.Logger)
	}
	deps.Logger = diagnostics.Protect(deps.Logger)
	if deps.TunnelStore == nil {
		deps.TunnelStore = tunnel.NewMemStore()
	}
	if deps.Recording == nil {
		deps.Recording = recording.NullStore{}
	}
	if deps.GraphicalTargets == nil {
		deps.GraphicalTargets = graphical.NewInMemoryRegistry()
	}
	if deps.LoginTickets == nil {
		deps.LoginTickets = NewLoginTicketStore()
	}

	posture := postureOf(deps.Config)
	deps.Logger.Info("security_posture", "environment", posture.Environment, "bind", posture.BindHost,
		"auth_mode", posture.AuthMode, "dev_opt_outs", posture.DevOptOuts, "secure", posture.Secure)

	s := &Server{
		deps:      deps,
		cfg:       deps.Config,
		metrics:   deps.Metrics,
		clock:     deps.Clock,
		logger:    deps.Logger,
		startTime: deps.Clock.Wall(),

		shutdownLimit: webserver.ShutdownLimit,

		sharePatterns: shareSessionPatterns(&deps.Config.UI),
		configuredAt:  make(map[string]time.Time, len(deps.Config.Sessions)),
		loginTickets:  deps.LoginTickets,
	}
	for _, session := range deps.Config.Sessions {
		s.configuredAt[session.SessionID] = session.CreatedAt
	}
	deps.Hub.MayDecide = s.mayDecide
	deps.Hub.State.TenantOf = s.sessionTenant
	s.watchOver()
	s.computeAllowedOrigins()
	if mode := deps.Config.Governance.OutputPolicy; mode != "" && mode != "off" && !deps.Hub.HasOutputPolicy() {
		return nil, errors.New("governance.output_policy is set, but the hub has no output gate: " +
			"give hub.TermHubConfig a server.NewOutputPolicyGate")
	}
	policy, _ := deps.Hub.PolicyGate().(fanout.PolicyGate)
	if policy == nil && configured(deps.Config.Governance.PolicyWebhookURL) {
		return nil, errors.New("governance.policy_webhook_url is set, but the hub does not ask it: " +
			"give hub.TermHubConfig a server.NewPolicyWebhook")
	}
	s.fanout = fanout.NewController(deps.Hub, fanout.Config{
		Clock:      deps.Clock,
		Authorizer: fanoutAuthorizer{registry: deps.Registry, authz: deps.Authz},
		Policy:     policy,
		Approvals:  deps.Hub.Approvals,
	})
	s.egress = deps.Egress
	if s.egress == nil {
		s.egress = NewEgressGuard(nil, deps.Clock.Wall)
	}
	if err := s.openGateways(); err != nil {
		return nil, err
	}
	s.handler = s.buildHandler()
	return s, nil
}

// computeAllowedOrigins normalizes Config.Server.AllowedOrigins into a lookup
// set (lowercased, trailing slash stripped) and detects the "*" wildcard,
// mirroring WebSocketOriginMiddleware's constructor.
func (s *Server) computeAllowedOrigins() {
	s.allowedOrigins = make(map[string]struct{})
	for _, o := range s.cfg.Server.AllowedOrigins {
		n := strings.ToLower(strings.TrimRight(o, "/"))
		if n == "*" {
			s.originWildcard = true
		}
		s.allowedOrigins[n] = struct{}{}
	}
}

// buildHandler registers every route on a ServeMux and wraps it in the
// middleware chain (outermost → innermost: request-logging/metrics, security
// headers, the length of a body, CORS/origin).
func (s *Server) buildHandler() http.Handler {
	mux := routetable.New()
	s.routes = mux
	s.registerHealthRoutes(mux)
	s.registerAPIRoutes(mux)
	s.registerSessionRoutes(mux)
	s.registerApprovalRoutes(mux)
	s.registerAPIKeyRoutes(mux)
	s.registerGraphicalTargetRoutes(mux)
	s.registerProfileRoutes(mux)
	s.registerTunnelRoutes(mux)
	s.registerSSERoutes(mux)
	s.registerWebhookRoutes(mux)
	s.registerRecordingRoutes(mux)
	s.registerBridgeRESTRoutes(mux)
	s.registerFanoutRoutes(mux)
	s.registerWSRoutes(mux)
	s.registerLoginTicketRoutes(mux.ServeMux)
	s.registerPageRoutes(mux)
	s.registerGatewayRoutes(mux)
	return s.requestLogging(s.securityHeaders(bodylimit.Wrap(s.corsAndOrigin(s.loopbackTicketMiddleware(wholeFingerprints(webserver.Routes(mux.ServeMux)))))))
}

// Handler returns the fully-wrapped HTTP handler for in-process testing via
// httptest.
func (s *Server) Handler() http.Handler { return s.handler }

// LoginTickets returns the server's loopback login ticket store.
func (s *Server) LoginTickets() *LoginTicketStore { return s.loginTickets }

// Metrics returns the server's counter map.
func (s *Server) Metrics() *Metrics { return s.metrics }

// MarkReady flips the readiness flag so /readyz and /api/health report 200.
// The Python server does this at the end of lifespan startup.
func (s *Server) MarkReady() { s.ready.Store(true) }

// isReady reports the readiness flag.
func (s *Server) isReady() bool { return s.ready.Load() }

// Addr is the bind address derived from config (host:port).
func (s *Server) Addr() string {
	return net.JoinHostPort(s.cfg.Server.Host, strconv.Itoa(s.cfg.Server.Port))
}

// Run binds Config.Server.{Host,Port}, starts background sweeps, marks the
// server ready, and serves until ctx is cancelled — then it gracefully drains
// HTTP, stops sweeps, and shuts the hub down. It is the CLI entry point.
func (s *Server) Run(ctx context.Context) error {
	ln, err := net.Listen("tcp", s.Addr())
	if err != nil {
		return err
	}
	return s.Serve(ctx, ln)
}

// Serve runs the server on an already-bound listener. Same lifecycle as Run.
func (s *Server) Serve(ctx context.Context, ln net.Listener) error {
	flight, err := startFlight(s.logger)
	if err != nil {
		_ = ln.Close()
		return err
	}
	handler := s.handler
	if flight != nil {
		defer flight.stop()
		handler = http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
			s.handler.ServeHTTP(w, r.WithContext(context.WithValue(r.Context(), flightKey{}, flight)))
		})
	}
	s.StartSweeps(ctx)
	s.MarkReady()
	s.runOnStarted(ctx, OnStartedTimeout)
	s.httpSrv = webserver.New(&http.Server{
		Handler:           handler,
		ReadHeaderTimeout: 30 * time.Second,
	})

	errCh := make(chan error, 1)
	go func() { errCh <- s.httpSrv.Serve(ln) }()
	s.logger.Info("uterm_server_listening", "addr", ln.Addr().String())
	// A server with the websocket auth gate switched off must say so. The
	// variable mints an admin principal for browser sockets, and a server
	// running that way was otherwise indistinguishable from a normal one —
	// the only safeguard was a comment telling operators not to set it.
	if os.Getenv(testModeEnvVar) == "1" {
		s.logger.Warn(testModeWarning)
	}

	select {
	case <-ctx.Done():
		s.Shutdown()
		return nil
	case err := <-errCh:
		if errors.Is(err, http.ErrServerClosed) {
			return nil
		}
		return err
	}
}

// runOnStarted runs the boot hook on the bound-but-not-yet-accepting listener,
// waiting at most OnStartedTimeout. An overrunning hook keeps going in the
// background; the server starts answering rather than staying shut.
func (s *Server) runOnStarted(ctx context.Context, timeout time.Duration) {
	hook := s.deps.OnStarted
	if hook == nil {
		return
	}
	done := make(chan struct{})
	go func() {
		defer close(done)
		hook(ctx)
	}()
	timer := time.NewTimer(timeout)
	defer timer.Stop()
	select {
	case <-done:
	case <-ctx.Done():
	case <-timer.C:
		s.logger.Warn("uterm_server_boot_slow", "timeout_s", timeout.Seconds())
	}
}

// Shutdown lets the open HTTP requests finish or ends them, ends the open sockets, stops
// sweeps, and shuts the hub down: who calls it may close the stores afterwards. It
// mirrors the Python lifespan shutdown sequence (ready=false first).
func (s *Server) Shutdown() {
	s.ready.Store(false)
	left := make(chan bool, 1)
	go func() { left <- s.sockets.End(s.shutdownLimit) }()
	if s.httpSrv != nil {
		s.httpSrv.Shutdown(s.shutdownLimit)
	}
	if !<-left {
		s.logger.Warn("uterm_server_sockets_do_not_end")
	}
	s.sweepWG.Wait()
	for _, visit := range s.visits.All() {
		visit.Close()
	}
	s.deps.Hub.Shutdown()
}
