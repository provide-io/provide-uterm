//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package cli

import (
	"context"
	"log/slog"
	"os/signal"
	"strings"
	"syscall"
	"time"

	"github.com/spf13/cobra"

	ptel "github.com/provide-io/provide-telemetry/go"

	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/annotation"
	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/audit"
	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/capturestate"
	cp "github.com/provide-io/provide-uterm/packages/provide-uterm-go/controlplane"
	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/controlplane/bootstrap"
	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/egress"
	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/hub"
	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/internal/diagnostics"
	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/recording"
	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/server"
	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/serverauth"
	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/serverconfig"
	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/tunnel"
)

// serverBundle is the assembled server plus the collaborators whose lifecycle
// the CLI owns (the control-plane engine and the resolved config/logger).
type serverBundle struct {
	srv      *server.Server
	hub      *hub.TermHub
	engine   cp.Engine
	cfg      *serverconfig.UtermServerConfig
	logger   *slog.Logger
	devToken string
	registry *SessionRegistryImpl
	// webhooks is the session-webhook manager wired into server.Deps. The
	// bundle keeps it so shutdown can release its delivery goroutines.
	webhooks *server.WebhookRegistry
	// tunnelStore is shared by the tunnel routes and the webhook deliverer's
	// live-share check; the bundle keeps it so both see one store.
	tunnelStore tunnel.Store
	// stopPam stops listening to logins, and returns once their socket is gone.
	stopPam func()
	// closeAudit stores the head of the audit log.
	closeAudit func()
	// telemetry has events left to deliver when everything else has ended; nil
	// without a webhook for them.
	telemetry *server.TelemetryWebhook
}

// newServerCmd registers the `server` subcommand — the primary command. It
// mirrors the Python `uterm server` flags exactly (--config/--host/--port).
func newServerCmd() *cobra.Command {
	cmd := &cobra.Command{
		Use:          "server",
		Args:         cobra.NoArgs,
		Short:        "run the reference hosted terminal server",
		Long:         "Run the provide-uterm reference server (Go port of the FastAPI + TermHub stack).",
		SilenceUsage: true,
		RunE: func(cmd *cobra.Command, _ []string) error {
			configPath, _ := cmd.Flags().GetString("config")
			host, _ := cmd.Flags().GetString("host")
			port, _ := cmd.Flags().GetInt("port")
			frontendDir, _ := cmd.Flags().GetString("frontend-dir")
			return runServer(cmd.Context(), configPath, host, port, frontendDir)
		},
	}
	f := cmd.Flags()
	f.String("config", "", "Path to a TOML config file")
	f.String("host", "", "Override the bind host")
	f.Int("port", 0, "Override the bind port")
	f.String("frontend-dir", "", "Path to the built frontend assets directory "+
		"(packages/provide-uterm-server/src/provide/uterm/server/frontend after `npm run build:frontend`); "+
		"empty serves a minimal vanilla shell with no static asset mount")
	return cmd
}

// applyServerOverrides applies --host/--port and re-derives public_base_url
// exactly like server/cli.py: host overrides when non-empty, port when
// non-zero, and public_base_url is rebuilt (scheme preserved) if either changed.
func applyServerOverrides(cfg *serverconfig.UtermServerConfig, host string, port int) {
	if host != "" {
		cfg.Server.Host = host
	}
	if port != 0 {
		cfg.Server.Port = port
	}
	if host != "" || port != 0 {
		scheme := "http"
		if strings.HasPrefix(cfg.Server.PublicBaseURL, "https://") {
			scheme = "https"
		}
		cfg.Server.AssumePublicBaseURL(cfg.Server.ListensAt(scheme))
	}
}

// buildSeams holds the collaborators buildServerFromConfig would otherwise
// resolve to a production default. It exists for one reason: the egress guard
// resolves DNS, and a test that proves "a name resolving into private
// space is refused" must not depend on a real resolver's answer for a name
// somebody else controls. Production callers pass nothing and get the defaults.
// The two constructor seams exist so tests can fail steps that cannot fail
// from a config: telemetry setup is process-global and succeeds once done, and
// server.New only refuses the nil dependencies this function never passes.
type buildSeams struct {
	// webhookResolver replaces net.DefaultResolver in the egress guard.
	webhookResolver server.EgressResolver
	// setupTelemetry replaces ptel.SetupTelemetry when non-nil.
	setupTelemetry func() error
	// newServer replaces server.New when non-nil.
	newServer func(server.Deps) (*server.Server, error)
}

// buildOption mutates [buildSeams].
type buildOption func(*buildSeams)

// withWebhookResolver injects the DNS resolver the egress guard uses.
func withWebhookResolver(r server.EgressResolver) buildOption {
	return func(s *buildSeams) { s.webhookResolver = r }
}

// buildServer assembles a runnable server from a config file + CLI overrides.
// It is the `uterm server` entry point; buildServerFromConfig does the wiring
// once the config is resolved, so callers that build a config another way (the
// live conformance driver, see livedriver.go) reuse the same assembly.
func buildServer(ctx context.Context, configPath, host string, port int, frontendDir string) (*serverBundle, error) {
	cfg, err := serverconfig.LoadServerConfig(configPath)
	if err != nil {
		return nil, err
	}
	applyServerOverrides(cfg, host, port)
	return buildServerFromConfig(ctx, cfg, frontendDir)
}

// buildServerFromConfig assembles a runnable server from an already-resolved
// config. It sets up telemetry (the app layer — the one place SetupTelemetry
// belongs), builds the authenticator/authz, TermHub, control-plane engine, and
// a concrete SessionRegistry, and returns the wired server without binding a
// socket.
func buildServerFromConfig(
	ctx context.Context,
	cfg *serverconfig.UtermServerConfig,
	frontendDir string,
	opts ...buildOption,
) (*serverBundle, error) {
	var seams buildSeams
	for _, opt := range opts {
		opt(&seams)
	}
	setupTelemetry := seams.setupTelemetry
	if setupTelemetry == nil {
		setupTelemetry = func() error { _, err := ptel.SetupTelemetry(); return err }
	}
	newServer := seams.newServer
	if newServer == nil {
		newServer = server.New
	}
	// App layer: initialise telemetry once, then thread the logger through.
	if err := setupTelemetry(); err != nil {
		return nil, err
	}
	logger := diagnostics.GetLogger(ctx, "provide.uterm")
	tellOfUnservedSettings(cfg, logger)

	apiKeys := serverauth.NewApiKeyStore()
	clock := hub.NewRealClock()
	guard := server.NewEgressGuard(seams.webhookResolver, clock.Wall)
	if proxy := cfg.Security.EgressProxyURL; proxy != nil {
		parsed, err := egress.ParseProxyURL(*proxy)
		if err != nil {
			return nil, err
		}
		guard.Proxy = parsed
	}
	trail := audit.NewTrail(ptel.GetLogger(ctx, "provide.uterm.audit"))
	auth, devToken, err := buildAuthenticator(cfg, apiKeys, guard, trail)
	if err != nil {
		return nil, err
	}

	metrics := server.NewMetrics()
	// The bus takes the same metric sink as the hub, or its subscriber-drop
	// counter never reaches /api/metrics.
	bus := hub.NewEventBus(hub.EventBusOptions{OnMetric: metrics.Inc})
	var policy hub.PolicyGate
	if webhook := server.NewPolicyWebhook(cfg, guard.Guard, clock.Wall); webhook != nil {
		policy = webhook
	}
	var behavior hub.BehavioralAuditGate
	if webhook := server.NewBehavioralAuditWebhook(cfg, guard.Guard, clock.Wall); webhook != nil {
		behavior = webhook
	}
	var telemetry hub.TelemetrySink
	telemetryWebhook := server.NewTelemetryWebhook(cfg, guard.Guard, clock.Wall, logger)
	if telemetryWebhook != nil {
		telemetry = telemetryWebhook
	}
	registry := NewSessionRegistry(cfg)
	registry.SetUshellWeb(server.UshellWeb(cfg.Security, guard))
	engine, err := bootstrap.New(controlPlaneConfig(cfg))
	if err != nil {
		return nil, err
	}
	if err := engine.Open(ctx); err != nil {
		return nil, err
	}
	// Migrate before anything reads a store. Nothing did previously, so a
	// missing schema went unnoticed; the graphical-target registry below is the
	// first real consumer and needs its table to exist.
	if err := engine.Migrate(ctx); err != nil {
		_ = engine.Close(ctx)
		return nil, err
	}

	h := hub.NewTermHub(hub.TermHubConfig{
		OnWorkerEmpty:       registry.RemoveIfDeserted,
		OutputPolicyGate:    server.NewOutputPolicyGate(cfg, guard.Guard, clock.Wall),
		PolicyGate:          policy,
		BehavioralAuditGate: behavior,
		TelemetrySink:       telemetry,
		BehavioralThresholds: hub.BehavioralThresholds{
			MaxCPS: cfg.Governance.BehavioralMaxCPS, MinJitter: cfg.Governance.BehavioralMinJitter,
		},
		Clock:                      clock,
		Logger:                     logger,
		EventBus:                   bus,
		OnMetric:                   metrics.Inc,
		WorkerToken:                cfg.Auth.WorkerBearerToken,
		JoinScreenTimeout:          cfg.JoinScreenTimeout,
		WorkerFrameOnInvalid:       cfg.WorkerFrameOnInvalid,
		BrowserRateLimitPerSec:     cfg.BrowserRateLimitPerSec,
		RestAcquireRateLimitPerSec: cfg.RestAcquireRateLimitPerSec,
		RestSendRateLimitPerSec:    cfg.RestSendRateLimitPerSec,
		MaxConnectionsPerPrincipal: cfg.MaxConnectionsPerPrincipal,
		MaxWorkers:                 cfg.MaxWorkers,
		// auth.delegate_roles is a privilege control (principal-role passthrough).
		// The hub field is *bool where nil means "default true", so pass the
		// address of the resolved config bool: an explicit false must not read as
		// unset. serverconfig defaults it to true, matching the hub default.
		DelegateRoles: &cfg.Auth.DelegateRoles,
		// governance.behavioral_audit_interval_s, mirroring the Python factory.
		BehavioralAuditIntervalS: cfg.Governance.BehavioralAuditIntervalS,
		// Match Python create_server_app: mint resume tokens on browser connect.
		ResumeStore: hub.NewControlPlaneResumeStore(engine, clock),
		ResumeTTLS:  300,
	})

	// Before anybody can do anything that belongs into the log.
	if cfg.Audit.ChainEnabled {
		if err := trail.Open(ctx, *cfg.Audit.ChainFile, engine, clock); err != nil {
			_ = engine.Close(ctx)
			return nil, err
		}
	}

	// The tunnel store is built here rather than left to server.New's nil
	// default because three collaborators have to share the *same* one: the
	// tunnel routes that mint shares, the webhook deliverer that has to know
	// whether a session holds one (see webhookManagerFor), and the registry,
	// which drops a session's shares with the session.
	tunnelStore := tunnel.NewMemStore()

	registry.SetTunnelStore(tunnelStore)
	// Every started session attaches itself to this hub as a worker, dialing
	// back into this same server on public_base_url — the reference's
	// HostedSessionRuntime arrangement, and what gives the hijack routes a
	// worker to lease.
	registry.SetHubLink(ctx, h, cfg.Server.PublicBaseURL, *cfg.Auth.WorkerBearerToken)
	// One recording store, shared: the sessions write into the same instance
	// the recording routes read from (for a memory store, the only way the
	// routes can see anything at all).
	// And one detector: the reference's factory hands every hosted session
	// the same PatternDetector, which is stateless.
	recordings := buildRecordingStore(cfg, guard)
	registry.SetRecording(recordings, annotation.NewPatternDetector(nil))
	// PAM capture sessions kept across a restart ([session_persistence]):
	// re-created now, after the migration and before the auto_start sessions
	// come up with them, each socket confined as PAM confines it.
	captureState, err := capturestate.Build(cfg, diagnostics.GetLogger(ctx, "provide.uterm.server.capture_state"))
	if err != nil {
		_ = engine.Close(ctx)
		return nil, err
	}
	registry.SetCaptureState(captureState)
	registry.RestoreCaptureSessions(ctx, func(socket string) bool {
		return server.CaptureSocketConfined(cfg.Pam, socket, logger)
	})
	if captureState != nil {
		go captureState.PruneLoop(ctx, capturestate.PruneInterval)
	}

	// Runtime graphical targets live in the control plane, so a sqlite backend
	// keeps them across restarts. A memory backend behaves as before.
	graphicalTargets, err := server.NewControlPlaneGraphicalTargets(cfg, engine)
	if err != nil {
		_ = engine.Close(ctx)
		return nil, err
	}

	webhooks := webhookManagerFor(cfg, bus, tunnelStore, clock, metrics, logger, guard)
	registry.SetWebhooks(webhooks)

	pam := server.NewPamIntegration(cfg.Pam, registry, h, guard, logger)
	pam.OnMetric = metrics.Inc

	srv, err := newServer(server.Deps{
		Hub:              h,
		Auth:             auth,
		Authz:            serverauth.NewAuthorizationServiceFromConfig(cfg, guard.Guard),
		Config:           cfg,
		Registry:         registry,
		APIKeys:          apiKeys,
		GraphicalTargets: graphicalTargets,
		TunnelStore:      tunnelStore,
		Webhooks:         webhooks,
		Egress:           guard,
		Audit:            trail,
		Metrics:          metrics,
		Clock:            clock,
		Version:          Version,
		Logger:           logger,
		Recording:        recordings,
		CaptureState:     captureState,
		Profiles:         serverconfig.NewFileProfileStore(cfg.Profiles.Directory),
		ControlPlane:     engine,
		Reap:             engine.Reap,
		FrontendDir:      frontendDir,
		// The one boot step: bring up the auto_start sessions once the socket is
		// bound. Every way of starting this server goes through Serve, so no
		// entry point can quietly ship without it.
		OnStarted: func(ctx context.Context) {
			// Logins that opened while no server was there, whose sessions then
			// start with the others.
			pam.AdoptLogins(ctx)
			registry.StartAutoStartSessions(ctx)
		},
	})
	if err != nil {
		_ = engine.Close(ctx)
		return nil, err
	}

	// PAM integration (opt-in): a no-op unless pam.notify_socket is set. Started
	// on the server context so it stops on shutdown. Port of run_pam_integration.
	stopPam := func() {}
	if cfg.Pam.NotifySocket != nil && *cfg.Pam.NotifySocket != "" {
		pamCtx, cancel := context.WithCancel(ctx)
		stopped := make(chan struct{})
		stopPam = func() {
			cancel()
			<-stopped
		}
		go func() {
			defer close(stopped)
			if err := pam.Run(pamCtx); err != nil {
				logger.Warn("pam_integration_error", "error", err)
			}
		}()
	}
	if behavior != nil {
		h.StartBehavioralAudit()
	}
	closeAudit := func() {}
	if cfg.Audit.ChainEnabled {
		closeAudit = trail.KeepHead(engine, time.Duration(cfg.ControlPlane.ReapIntervalS)*time.Second)
	}
	return &serverBundle{
		srv: srv, hub: h, engine: engine, cfg: cfg,
		logger: logger, devToken: devToken, registry: registry,
		webhooks: webhooks, tunnelStore: tunnelStore, stopPam: stopPam, closeAudit: closeAudit,
		telemetry: telemetryWebhook,
	}, nil
}

// shutdown releases what the server used, once nothing is served: it stops
// listening to logins, then stops every session, settling any recording a connection could not close (reported
// if it still cannot be written), then the webhook delivery loops, so that
// nothing is sent to a third party once the server has stopped, and last the
// control plane, which the end of the audit log is stored in.
func (b *serverBundle) shutdown() error {
	ctx := context.Background()
	b.stopPam()
	b.registry.Shutdown(ctx)
	b.webhooks.Shutdown()
	b.telemetry.Drain()
	b.closeAudit()
	return b.engine.Close(ctx)
}

// webhookManagerFor builds the session-webhook manager. Without this the
// webhook routes answer 503 and `webhooks.allow_loopback_destinations` has
// nowhere to arrive, so the egress contract it governs is never consulted.
//
// This is also where conformance/EGRESS_GUARD.md §3's effective permission is
// computed — once, here, and never re-derived at a call site:
//
//	effective_allow_loopback = webhooks.allow_loopback_destinations
//	                           OR is_loopback_host(server.host)
//
// The bind term is what keeps the default configuration usable. The default bind
// is 127.0.0.1, so without it a stock deployment listens only on loopback *and*
// refuses loopback webhook destinations: a guard that stops no attacker (there
// is no remote caller to stop) while breaking every single-box deployment.
func webhookManagerFor(
	cfg *serverconfig.UtermServerConfig,
	bus *hub.EventBus,
	tunnelStore tunnel.Store,
	clock hub.Clock,
	metrics *server.Metrics,
	logger *slog.Logger,
	guard *server.EgressGuard,
) *server.WebhookRegistry {
	allowLoopback := cfg.Webhooks.AllowLoopbackDestinations || serverconfig.IsLoopbackHost(cfg.Server.Host)
	return server.NewWebhookRegistry(server.WebhookOptions{
		Guard:                     guard,
		EventBus:                  bus,
		AllowLoopbackDestinations: allowLoopback,
		OnMetric:                  metrics.Inc,
		Now:                       clock.Wall,
		Logger:                    logger,
		HasLiveTunnelShare: func(sessionID string) bool {
			return server.LiveTunnelShare(tunnelStore, sessionID, clock.Wall())
		},
	})
}

// buildRecordingStore selects the recording store from config, as the
// reference's build_recording_store does: a webhook store when store_type is
// "webhook" and there is a URL to deliver to, an in-memory store, a NullStore
// for "null", and otherwise — including "webhook" with no URL — the local JSONL
// store rooted at the configured directory. guard rules on where the webhook is.
func buildRecordingStore(cfg *serverconfig.UtermServerConfig, guard *server.EgressGuard) recording.Store {
	rc := cfg.Recording
	switch {
	case rc.StoreType == "webhook" && rc.WebhookURL != nil && *rc.WebhookURL != "":
		secret := ""
		if rc.WebhookSecret != nil { // pragma: allowlist secret
			secret = *rc.WebhookSecret
		}
		timeout := time.Duration(rc.WebhookTimeoutS * float64(time.Second))
		return server.NewWebhookRecordingStore(*rc.WebhookURL, secret, timeout, guard)
	case rc.StoreType == "memory":
		return recording.NewInMemoryStore()
	case rc.StoreType == "null":
		return recording.NullStore{}
	default:
		return recording.NewLocalFileStore(rc.Directory)
	}
}

// controlPlaneConfig maps the server config's control-plane section onto the
// control-plane package Config.
func controlPlaneConfig(cfg *serverconfig.UtermServerConfig) cp.Config {
	dbURL := ""
	if cfg.ControlPlane.DatabaseURL != nil {
		dbURL = *cfg.ControlPlane.DatabaseURL
	}
	return cp.Config{Backend: cp.Backend(cfg.ControlPlane.Backend), DatabaseURL: dbURL}
}

// runServer builds the server and runs it until SIGINT/SIGTERM, then shuts down
// gracefully (HTTP drain + hub shutdown via server.Run, then the engine).
func runServer(ctx context.Context, configPath, host string, port int, frontendDir string) error {
	if ctx == nil {
		ctx = context.Background()
	}
	sigCtx, stop := signal.NotifyContext(ctx, syscall.SIGINT, syscall.SIGTERM)
	defer stop()

	bundle, err := buildServer(sigCtx, configPath, host, port, frontendDir)
	if err != nil {
		return err
	}
	defer func() { _ = bundle.shutdown() }()

	bundle.logger.Info("uterm_server_start",
		"addr", bundle.srv.Addr(),
		"public_base_url", bundle.cfg.Server.PublicBaseURL,
		"auth_mode", bundle.cfg.Auth.Mode)

	// auto_start sessions are spawned by the server's OnStarted hook, once the
	// listener is bound (see buildServerFromConfig) — not here, so that this
	// entry point and the live-conformance one cannot disagree about whether a
	// configured session comes up.
	return bundle.srv.Run(sigCtx)
}
