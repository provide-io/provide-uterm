//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/**
 * A configuration document in, a running application out.
 *
 * Port of the wiring `provide.uterm.server.app.create_server_app` does before
 * anything is served: validate the auth mode, stand the stub identity provider
 * up when the mode asks for one, fill the session definitions out of the
 * configuration, and hand the result to the router.
 *
 * The `dev_token` guard is carried over exactly. That mode is only safe
 * because the address it binds is one nothing else can reach, and the
 * reference refuses to start rather than bind it anywhere routable — a
 * refusal, not a warning, because a warning in a startup log is a thing
 * nobody reads until afterwards.
 */

import { PatternDetector } from "../annotation/index.ts";
import type { CaptureStateStore } from "../capturestate/index.ts";
import { bootstrapControlPlane, type ControlPlane, databasePath } from "../controlplane/index.ts";
import { effectiveAllowLoopbackDestinations, type WebhookEgressConfig } from "../egress/index.ts";
import { pyStrip } from "../pycompat/index.ts";
import { type AuthSettings, applyCfAccessTeamDomain, type DevIdpAuthConfig, setupDevIdp } from "../serverauth/index.ts";
import {
  coerceServerConfig,
  computeSecurityPosture,
  deepMerge,
  normalizeDocument,
  type PostureConfig,
  resolveSecurityHeaders,
  SERVER_CONFIG_DEFAULTS,
  type SecurityHeaderConfig,
  validateServerConfig,
} from "../serverconfig/index.ts";
import { getLogger, type Logger } from "../telemetry/index.ts";
import { createServerApp, type ServerApp, type ServerAppOptions } from "./app.ts";
import type { AuditChainSettings } from "./audit-log.ts";
import { WebhookAuthorization } from "./authorization-provider.ts";
import { captureStateStore, type PersistenceSettings } from "./capture-state.ts";
import {
  authModeComplaint,
  authSecretsComplaint,
  devHeadersComplaint,
  type GatewayBounds,
  type GuardedAuthSettings,
  gatewaysComplaint,
  unsignedIdentityComplaint,
} from "./config-guards.ts";
import { registerHostedConnectors } from "./connect/index.ts";
import { outboundWay } from "./feature.ts";
import { type InputPolicyGate, WebhookInputPolicyGate } from "./input-policy.ts";
import { INITIAL_METRICS } from "./operations.ts";
import { configuredOutputPolicy, type OutputPolicy } from "./output-policy.ts";
import { policyWebhookOf } from "./policy-webhook.ts";
import { movedTo, urlOf } from "./public-url.ts";
import { ControlPlaneResumeStore } from "./resume-store.ts";
import { SessionHub } from "./session-hub.ts";
import { SessionLifecycle } from "./session-lifecycle.ts";
import { buildRecordingStore, recordingSettingsFrom } from "./session-recording.ts";
import { SessionRegistry } from "./session-registry.ts";
import { SessionRuntimes } from "./session-runtime.ts";
import { sessionDefinitionFrom } from "./session-status.ts";
import { refuseUnservedSettings } from "./setting-support.ts";
import { TelemetryWebhook } from "./telemetry-webhook.ts";
import { resumesInto } from "./terminal-sockets.ts";
import { ushellSend } from "./ushell-web.ts";
import { governanceWebhook } from "./webhook-question.ts";

/**
 * The version this server reports.
 *
 * Held against `package.json` by a test rather than read from it, so nothing
 * in the request path has to reach a filesystem a Worker does not have.
 */
export const SERVER_VERSION = "0.8.0";

/** A configuration that will not start a server. */
export class ServerBootstrapError extends Error {}

/** How to bootstrap. */
export interface BootstrapOptions {
  /** A configuration document, merged over the defaults. */
  document?: Readonly<Record<string, unknown>> | undefined;
  /** Where to listen in place of where the document says, as a command line has it. Every link names it then. */
  address?: { host?: string; port?: number } | undefined;
  /** Overrides the document's `auth.mode`, as a command line would. */
  authMode?: string | undefined;
  /** Where the built frontend is. Without it the pages are there and its files are not. */
  frontendDir?: string | undefined;
  /** The clock, in seconds. The runtime's own unless a test says otherwise. */
  now?: (() => number) | undefined;
  /** Where the stub IdP's secrets come from. The runtime's own by default. */
  randomToken?: ((bytes: number) => string) | undefined;
  /**
   * Where the hub reports a callback that failed. The runtime's by default.
   *
   * Reachable so an embedder can route this server's output into their own
   * logging rather than have it written to stderr from under them.
   */
  logger?: Logger | undefined;
  /**
   * Notified when a worker's hijack state changes.
   *
   * Nothing shipped subscribes, and the reference's hosted factory leaves the
   * equivalent hook unassigned for the same reason — the transitions are
   * already carried by the events log and the hijack-state broadcast. It is
   * accepted here so the hook is *reachable* from the hosted path instead of
   * being a parameter only a hand-built hub could ever pass.
   */
  onHijackChanged?: ((workerId: string, enabled: boolean, owner?: string) => void | Promise<void>) | undefined;
  /**
   * Asked before the holder of a lease types anything.
   *
   * The webhook of `governance.policy_webhook_url` unless this is given, and
   * nobody when neither is.
   */
  inputPolicy?: InputPolicyGate | undefined;
  /** What is hidden from whom in what a terminal shows. Overrides governance.output_policy. */
  outputPolicy?: OutputPolicy | undefined;
  /** How services the operator configured are reached. The platform's own way unless a test says otherwise. */
  outbound?: ServerAppOptions["outbound"];
  /** Let every WebSocket in as an admin's. For end-to-end tests of a browser; nothing a configuration can turn on. */
  testMode?: boolean | undefined;
}

/** Everything a caller needs once the server is assembled. */
export interface BootstrappedServer {
  app: ServerApp;
  registry: SessionRegistry;
  /**
   * The hub this server's leases are arbitrated through.
   *
   * Exposed because a caller that wants to inspect who holds what has nowhere
   * else to ask, and because the runtimes and the application share exactly
   * this one — a second hub would arbitrate separately over the same terminal.
   */
  hub: SessionHub;
  /**
   * The sessions this server can bring up, and the thing that brings them.
   *
   * Assembled but not started: the reference starts its own from the
   * application lifespan, once the process is committed to serving. Whoever
   * binds the socket calls {@link SessionRuntimes.startAutoStart} — see
   * `conformance/serve.ts` — and {@link SessionRuntimes.stopAll} on the way
   * out. Bootstrapping stays synchronous, and a caller that only wants to
   * *inspect* a configuration does not start connectors by doing so.
   */
  runtimes: SessionRuntimes;
  /** The `auth` section after the stub IdP rewrote it, if it did. */
  auth: DevIdpAuthConfig & AuthSettings;
  /**
   * The token the stub IdP minted, or the empty string in any other mode.
   *
   * A conformance driver announces it; a person reads it out of the file the
   * reference writes. Either way it is a real credential and goes through the
   * real validator.
   */
  token: string;
  /** Where the configuration has it listen. */
  listen: { host: string; port: number };
  /** The whole configuration as the schema reads it, for whatever else needs to. */
  config: Readonly<Record<string, unknown>>;
  /**
   * Every counter this server has emitted, and what it stands at.
   *
   * The port of the reference factory's own `metrics` dict: it keeps the
   * counters beside the application it assembled and hands the hub a closure
   * that increments them. Live rather than a snapshot — a caller holding this
   * sees each increment as it happens, which is what a `/api/metrics` handler
   * would need and what a test needs to assert a counter was observed at all.
   *
   * Every known name is there from the start, at zero: `/api/metrics` serves
   * this, and an absent name there would read as a counter that does not exist
   * rather than one that has not fired.
   */
  metrics: ReadonlyMap<string, number>;
  /**
   * Whether this server may deliver a webhook to a loopback destination.
   *
   * `webhooks.allow_loopback_destinations`, *or* a loopback bind — §3 of
   * `conformance/EGRESS_GUARD.md`. Computed here, once, because this is where
   * the server is built from configuration: a permission recomputed at each
   * call site is a permission that ends up answered two different ways, and
   * the bind term in particular is easy to forget in one of them. The
   * session webhooks are handed this value.
   */
  allowLoopbackDestinations: boolean;
}

/** The `[security]` section, as far as this server acts on it. */
interface SecuritySettings extends SecurityHeaderConfig {
  dev_mode_acknowledged: boolean;
  block_private_connector_targets: boolean;
  ushell_block_private_addresses: boolean;
  egress_proxy_url: string | null;
}

/** Stop the server on what is wrong with its configuration, if anything is. */
function refuse(complaint: string | undefined): void {
  if (complaint !== undefined) {
    throw new ServerBootstrapError(complaint);
  }
}

/**
 * One section of the configuration.
 *
 * Always there, and read without a fallback: the defaults define every
 * section and every field in it, so a `?? {}` here would be a branch nothing
 * can take and a place for a genuinely missing section to hide.
 */
function section<T = Record<string, unknown>>(config: Readonly<Record<string, unknown>>, name: string): T {
  return config[name] as T;
}

/**
 * The whole configuration: the document over the defaults, as the schema reads it.
 *
 * @throws {ServerBootstrapError} When it holds something the schema refuses,
 *   a name it does not define included. A misspelt setting is otherwise one
 *   that silently does nothing.
 */
function checkedConfig(options: BootstrapOptions): Record<string, unknown> {
  const document = normalizeDocument(options.document ?? {});
  if (options.address !== undefined) {
    document.server = movedTo((document.server ?? {}) as Record<string, unknown>, options.address);
  }
  const merged = deepMerge(SERVER_CONFIG_DEFAULTS, document);
  if (options.authMode !== undefined) {
    merged.auth = { ...section<object>(merged, "auth"), mode: options.authMode };
  }
  const wrong = validateServerConfig(merged).map(({ loc, msg }) => `${loc.join(".")}: ${msg}`);
  refuse(wrong.length === 0 ? undefined : wrong.join("\n"));
  const config = coerceServerConfig(merged);
  const server = section<Parameters<typeof urlOf>[0] & { public_base_url: string }>(config, "server");
  if (!(document.server as { public_base_url?: string } | undefined)?.public_base_url) {
    // The one of the defaults goes with their own host and port.
    server.public_base_url = urlOf(server);
  }
  return config;
}

/** Whether the operator wrote out where the server is, and it listens there. */
function writesAddress({ document, address = {} }: BootstrapOptions): boolean {
  const { public_base_url: url } = (document?.server ?? {}) as { public_base_url?: string };
  return Boolean(url) && Object.keys(address).length === 0;
}

/** Where state is kept. A database is opened when the server starts. */
function controlPlaneOf(config: Readonly<Record<string, unknown>>): ControlPlane {
  const { backend, database_url: url } = section(config, "control_plane");
  if (backend === "memory") {
    return bootstrapControlPlane({ backend });
  }
  // The schema has seen to it that there is one.
  const databaseUrl = url as string;
  try {
    databasePath(databaseUrl);
  } catch (error) {
    refuse(`control_plane.database_url: ${(error as Error).message}`);
  }
  return bootstrapControlPlane({ backend: "sqlite", databaseUrl });
}

/** What keeps captured sessions, if the configuration asks for that. */
function captureStateOf(
  config: Readonly<Record<string, unknown>>,
  now: () => number,
  logger: Logger | undefined,
): CaptureStateStore | undefined {
  try {
    return captureStateStore(section<PersistenceSettings>(config, "session_persistence"), now, logger);
  } catch (error) {
    // Without a private place for them there would be screens that others can read.
    throw new ServerBootstrapError((error as Error).message);
  }
}

/** How the audit chain is kept, if one is. The schema has seen to the file's name. */
function auditChainSettings(
  config: Readonly<Record<string, unknown>>,
  heads: ControlPlane,
): AuditChainSettings | undefined {
  const { chain_enabled: isKept, chain_file: path } = section(config, "audit");
  const checkpointEveryS = section(config, "control_plane").reap_interval_s as number;
  return isKept ? { path: path as string, heads, checkpointEveryS } : undefined;
}

/**
 * Assemble a server.
 *
 * @throws {ServerBootstrapError} When the schema refuses the configuration, when
 *   it sets something this server does not implement and must not ignore, or
 *   when what it sets is not safe to serve.
 */
export function bootstrapServer(options: BootstrapOptions = {}): BootstrappedServer {
  const config = checkedConfig(options);
  const auth = section<DevIdpAuthConfig & AuthSettings & GuardedAuthSettings>(config, "auth");
  auth.mode = pyStrip(auth.mode).toLowerCase();
  const host = pyStrip(section<{ host: string }>(config, "server").host).toLowerCase();
  refuse(authModeComplaint(auth, host));
  // Read before the stub IdP rewrites the section, and told last: what is wrong
  // with a setting everywhere comes before what is missing here.
  const logger = options.logger ?? getLogger("provide.uterm.server.config");
  const unserved = refuseUnservedSettings(config, logger);
  const declaredAuthMode = auth.mode;
  let token = "";
  if (auth.mode === "dev_token") {
    // Rewrites `auth` in place, leaving the mode as `jwt`: from here on there
    // is one authentication path in the process, and it is the production one.
    token = setupDevIdp(auth, { now: options.now, randomToken: options.randomToken }).token;
  } else {
    // A team domain stands for a key set, so what is wrong is not a missing key.
    applyCfAccessTeamDomain(auth as unknown as Record<string, unknown>);
  }
  refuse(authSecretsComplaint(auth, host));
  refuse(unserved);
  const security = section<SecuritySettings>(config, "security");
  refuse(devHeadersComplaint(security, host));
  refuse(unsignedIdentityComplaint(auth, config.environment as string, host));
  refuse(gatewaysComplaint(config as unknown as GatewayBounds, host, writesAddress(options)));
  if (auth.mode === "header") {
    logger.warn(
      {
        trusted_proxy_count: auth.trusted_proxy_ips.length,
        reason: "a caller that reaches this server directly can claim any identity",
      },
      "auth_mode_header_trusts_identity_headers",
    );
  }

  const recording = recordingSettingsFrom(section(config, "recording"));
  const createdAt = new Date(Math.trunc((options.now ?? (() => Date.now() / 1000))() * 1000)).toISOString();
  const entries = config.sessions as Readonly<Record<string, unknown>>[];
  const registry = new SessionRegistry(
    entries.map((entry) => sessionDefinitionFrom(entry, createdAt)),
    recording.enabledByDefault,
  );

  // The hub is built before the application and the runtimes because both hold
  // it: the lease routes arbitrate through it, and a session that starts
  // attaches to it as a worker. One hub per server — two would arbitrate
  // separately over the same terminal.
  // The ceilings are read straight off the configuration: every field has a
  // default, so a document that never mentions them still supplies the
  // reference's own numbers, and one that does supplies numbers the schema has
  // already refused if they were unusable.
  // The counters are owned here, by the thing that assembled the server, and
  // the hub is handed a closure over them — the same arrangement as the
  // reference factory's `metrics` dict and `_inc_metric`. Handing the hub a
  // sink is not optional decoration: the store discards every counter when it
  // has none, so a hosted server that left this out would emit its whole
  // metrics surface into nothing while every call site still read correctly.
  const metrics = new Map(INITIAL_METRICS.map((name) => [name, 0]));
  const clock = options.now ?? (() => Date.now() / 1000);
  const policyEngine = governanceWebhook({ config, outbound: options.outbound, clock }, "authz_webhook");
  const fleet = governanceWebhook({ config, outbound: options.outbound, clock }, "telemetry_webhook");
  registerHostedConnectors(options.logger ?? getLogger("provide.uterm.server.connectors"));
  const policyWebhook = policyWebhookOf(config, options.now);
  const controlPlane = controlPlaneOf(config);
  const onMetric = (name: string, value: number) => {
    metrics.set(name, (metrics.get(name) ?? 0) + value);
  };
  const hub = new SessionHub({
    wallNow: options.now,
    // One in memory is no use for tokens: it would copy them all for each.
    resumeStore: controlPlane.backend === "sqlite" ? new ControlPlaneResumeStore(controlPlane, clock) : undefined,
    inputPolicy: options.inputPolicy ?? (policyWebhook && new WebhookInputPolicyGate(policyWebhook)),
    outputPolicy: options.outputPolicy ?? configuredOutputPolicy(config, options.now),
    restAcquireRate: config.rest_acquire_rate_limit_per_sec as number,
    restSendRate: config.rest_send_rate_limit_per_sec as number,
    maxWorkers: config.max_workers as number,
    maxConnectionsPerPrincipal: config.max_connections_per_principal as number,
    workerToken: auth.worker_bearer_token,
    joinScreenTimeout: config.join_screen_timeout as "keep" | "retry" | "warn",
    rejectInvalidWorkerFrames: config.worker_frame_on_invalid === "reject",
    browserRate: config.browser_rate_limit_per_sec as number,
    authorization:
      policyEngine &&
      new WebhookAuthorization(policyEngine, options.logger ?? getLogger("provide.uterm.server.authorization")),
    telemetry: fleet && new TelemetryWebhook(fleet, options.logger ?? getLogger("provide.uterm.server.telemetry")),
    delegateRoles: section(config, "auth").delegate_roles as boolean,
    allowStaleOwnerRoleResume: config.allow_stale_owner_role_resume as boolean,
    sessionOf: (workerId) => registry.definition(workerId),
    mayResume: (kept) => resumesInto(registry, kept),
    logger: options.logger,
    onMetric,
    onHijackChanged: options.onHijackChanged,
    onBrowsersGone: (sessionId) => sessions.browsersGone(sessionId),
  });
  const captureState = captureStateOf(config, clock, options.logger);
  // The runtimes record: the store the configuration chose, and its knobs.
  const runtimes = new SessionRuntimes(registry, hub, {
    now: options.now,
    recordingStore: buildRecordingStore(recording, {
      ...outboundWay({ config, outbound: options.outbound }),
      logger: options.logger ?? getLogger("provide.uterm.server.recording"),
      onMetric,
    }),
    recordingSettings: recording,
    // One detector for every session, as the reference's factory builds it:
    // it is stateless, and each recording wraps it in streams of its own.
    detector: new PatternDetector(),
    blockPrivateConnectorTargets: security.block_private_connector_targets,
    captureState,
    captureSocketMode: section(config, "pam").capture_socket_mode as number,
    ushellSend: ushellSend(
      security.ushell_block_private_addresses,
      outboundWay({ config, outbound: options.outbound }),
    ),
  });
  const sessions = new SessionLifecycle({
    registry,
    hub,
    runtimes,
    captureState,
    now: options.now,
    logger: options.logger,
    maxSessions: (section(config, "server").max_sessions as number | null) ?? undefined,
    defaultVisibility: section(config, "security").default_session_visibility as string,
    blockPrivateConnectorTargets: security.block_private_connector_targets,
  });
  // Read off the merged document, so a deployment that never mentioned
  // `[webhooks]` still gets the reference's own default and the bind term.
  const allowLoopbackDestinations = effectiveAllowLoopbackDestinations(config as unknown as WebhookEgressConfig);
  const posture = computeSecurityPosture({
    ...config,
    auth: { ...auth, _declared_auth_mode: declaredAuthMode },
  } as unknown as PostureConfig);
  const { environment, bind_host, auth_mode, dev_opt_outs, secure } = posture;
  logger.info({ environment, bind_host, auth_mode, dev_opt_outs, secure }, "security_posture");
  const app = createServerApp({
    appPath: String(section(config, "ui").app_path),
    tokenCookie: String(section(config, "auth").token_cookie),
    registry,
    auth,
    hub,
    sessions,
    recordings: runtimes,
    captureState,
    version: SERVER_VERSION,
    controlPlane,
    startupTime: (options.now ?? (() => Date.now() / 1000))(),
    now: options.now,
    logger: options.logger,
    auditChain: auditChainSettings(config, controlPlane),
    securityHeaders: resolveSecurityHeaders(security),
    frontendDir: options.frontendDir,
    allowedOrigins: section(config, "server").allowed_origins as string[],
    allowAdhocBrowserObservers: section(config, "auth").allow_adhoc_browser_observers as boolean,
    testMode: options.testMode,
    config,
    metrics,
    posture,
    allowLoopbackDestinations,
    outbound: options.outbound,
  });
  // The address that was judged above, and no other spelling of it.
  const listen = { host, port: section(config, "server").port as number };
  return { app, registry, hub, runtimes, auth, token, listen, config, metrics, allowLoopbackDestinations };
}
