//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

using Provide.Uterm.Defaults;
using Provide.Uterm.Hub;

namespace Provide.Uterm.ServerConfig;

/// <summary>Auth section of server.toml.</summary>
public sealed class AuthConfig
{
    public string Mode { get; set; } = "jwt";
    public string PrincipalHeader { get; set; } = "x-uterm-principal";
    public string RoleHeader { get; set; } = "x-uterm-role";
    public string TenantHeader { get; set; } = "x-uterm-tenant";
    public string PrincipalCookie { get; set; } = "uterm_principal";
    public string TenantCookie { get; set; } = "uterm_tenant";
    public string RoleCookie { get; set; } = "uterm_role";
    public string SurfaceCookie { get; set; } = "uterm_surface";
    public string TokenCookie { get; set; } = "uterm_token";
    public string JwtIssuer { get; set; } = "provide-uterm";
    public string JwtAudience { get; set; } = "provide-uterm-server";
    public string? JwtJwksUrl { get; set; }
    public string? JwtPublicKeyPem { get; set; }
    public List<string> JwtAlgorithms { get; set; } = new() { "HS256" };
    public int ClockSkewSeconds { get; set; } = 15;
    public string JwtRolesClaim { get; set; } = "roles";
    public string JwtScopesClaim { get; set; } = "scope";
    public string JWTTenantClaim { get; set; } = "tenant_id";
    /// <summary>
    /// Applied when a verified JWT carries no known roles (typical Cloudflare Access
    /// assertions). Filtered to viewer/operator/admin; unknown values fall back to viewer.
    /// </summary>
    public string? JwtDefaultRole { get; set; }
    /// <summary>
    /// When set, auto-fills empty <see cref="JwtJwksUrl"/> / <see cref="JwtIssuer"/> for
    /// Cloudflare Access team domain. JWT material still comes only from verified token
    /// sources (Bearer / CF-Access-JWT-Assertion / CF_Authorization) — never the spoofable
    /// Cf-Access-Authenticated-User-Email header.
    /// </summary>
    public string? CfAccessTeamDomain { get; set; }
    public string? WorkerBearerToken { get; set; }

    /// <summary>
    /// Whether anybody but a global admin may watch a worker without a registered
    /// session. There is no visibility to consult for one, so the default is no.
    /// </summary>
    public bool AllowAdhocBrowserObservers { get; set; }

    public bool ApiKeysEnabled { get; set; }
    public bool HeaderModeAcknowledged { get; set; }
    /// <summary>Hold the secrets to their floor on a loopback bind too.</summary>
    public bool RequireJwtInProduction { get; set; }
    public List<string> TrustedProxyIps { get; set; } = new();
    public string IdentityProvider { get; set; } = "local";
    public string? WebhookIdpUrl { get; set; }
    public string? WebhookIdpSecret { get; set; }
    public double WebhookIdpTimeoutS { get; set; } = 2.0;
    /// <summary>Believe only an answer signed with <see cref="WebhookIdpSecret"/>.</summary>
    public bool WebhookIdpRequireSignedResponse { get; set; } = true;
    /// <summary>
    /// Believe only an answer that names the nonce of its request. One replayed to
    /// this process is refused either way; one replayed to another is not.
    /// </summary>
    public bool WebhookIdpRequireResponseNonce { get; set; }
    /// <summary>Headers sent to the identity provider besides those that carry credentials.</summary>
    public List<string> WebhookIdpForwardHeaders { get; set; } = new();
    /// <summary>Cookies sent to it besides those that carry credentials.</summary>
    public List<string> WebhookIdpForwardCookies { get; set; } = new();

    /// <summary>The SSH gateways that people may log in through.</summary>
    public List<GatewayConfig> Gateways { get; set; } = [];

    /// <summary>For how long somebody's own SSH key is good after they last signed in.</summary>
    public int SshKeyMaxIdleDays { get; set; } = 30;
}

/// <summary>An SSH gateway that people may log in through.</summary>
/// <param name="Id">What it goes by.</param>
/// <param name="PublicKey">The PEM of the P-256 key that proves its passes.</param>
/// <param name="AllowAdmin">Whether an admin who comes through it is one.</param>
public sealed record GatewayConfig(string Id, string PublicKey, bool AllowAdmin = false);

public sealed class ServerBindConfig
{
    public string Host { get; set; } = TerminalDefaults.ServerHost;
    public int Port { get; set; } = TerminalDefaults.ServerPort;
    public string PublicBaseUrl { get; set; } = "";
    public string Title { get; set; } = "provide-uterm-server";
    public List<string> AllowedOrigins { get; set; } = new();
    public int? MaxSessions { get; set; }

    // What PublicBaseUrl says when nobody wrote it out.
    private string? _assumedBaseUrl;

    /// <summary>Whether <see cref="PublicBaseUrl"/> was written out.</summary>
    internal bool NamesPublicAddress => PublicBaseUrl != _assumedBaseUrl;

    /// <summary>Have an address, if nobody wrote one out.</summary>
    public void DerivePublicBaseUrl()
    {
        if (string.IsNullOrWhiteSpace(PublicBaseUrl)) AssumeListeningAddress();
    }

    /// <summary>
    /// Take where the server listens for its address, though nobody has said that it is. It
    /// stays <c>https</c> where that was.
    /// </summary>
    public void AssumeListeningAddress()
    {
        var scheme = PublicBaseUrl.StartsWith("https://", StringComparison.Ordinal) ? "https" : "http";
        PublicBaseUrl = _assumedBaseUrl = $"{scheme}://{(Host.Contains(':') ? $"[{Host}]" : Host)}:{Port}";
    }
}

public sealed class UiConfig
{
    public string AppPath { get; set; } = "/app";
    public string AssetsPath { get; set; } = "/_terminal";
    /// <summary>Base of the xterm CSS and JS every page loads (jsDelivr or another); empty loads none.</summary>
    public string XtermCdn { get; set; } = "https://cdn.jsdelivr.net/npm/@xterm/xterm@6.0.0";
    public string FitAddonCdn { get; set; } = "https://cdn.jsdelivr.net/npm/@xterm/addon-fit@0.11.0";
    public string FontsCdn { get; set; } = "https://fonts.googleapis.com/css2?family=Fira+Code:wght@400;700&display=swap";
    /// <summary>SRI hash of xterm.js (sha384-…); empty disables integrity.</summary>
    public string XtermCdnIntegrity { get; set; } = "";
    public string FitAddonCdnIntegrity { get; set; } = "";
}

/// <summary>
/// Mount-path normalisation for <see cref="UiConfig"/>, ported from the
/// reference's <c>config_schema._clean_path</c>.
/// </summary>
/// <remarks>
/// The leading run collapses to one slash rather than being kept: the path is a
/// link and redirect prefix (<c>appPath + "/operator/..."</c>), and one that
/// begins <c>//</c> is a protocol-relative URL pointing off-site. Browsers read
/// a backslash as <c>/</c> and drop tab/CR/LF, so those join the run.
/// </remarks>
public static class UiPaths
{
    private static readonly char[] LeadingRun = { '/', '\\', '\t', '\r', '\n' };

    /// <summary>The reference's <c>_clean_path</c>: one leading slash, no trailing one, root kept as <c>/</c>.</summary>
    public static string Clean(string? value, string fallback)
    {
        var text = string.IsNullOrEmpty(value) ? fallback : value;
        var start = 0;
        while (start < text.Length && Screen.PyText.IsPySpace(text[start]))
        {
            start++;
        }
        var end = text.Length;
        while (end > start && (text[end - 1] == '/' || Screen.PyText.IsPySpace(text[end - 1])))
        {
            end--;
        }
        return "/" + text[start..end].TrimStart(LeadingRun);
    }

    /// <summary>
    /// The prefix a route or link is built on: a blank value takes
    /// <paramref name="fallback"/>, and the root becomes empty so
    /// <c>prefix + "/x"</c> can never begin <c>//</c>.
    /// </summary>
    public static string MountPrefix(string? value, string fallback)
    {
        if (string.IsNullOrWhiteSpace(value))
        {
            return fallback;
        }

        var cleaned = Clean(value, fallback);
        return cleaned == "/" ? "" : cleaned;
    }
}

public sealed class RecordingConfig
{
    public bool EnabledByDefault { get; set; }
    public string Directory { get; set; } = ".uterm-recordings";
    public long MaxBytes { get; set; }

    /// <summary>After how many seconds without a write a recording on file is deleted; 0 keeps them all.</summary>
    public long RetentionS { get; set; }
    public string ControlChannelMode { get; set; } = "exclude";
    public bool RedactSensitive { get; set; } = true;
    public string StoreType { get; set; } = "local";
}

public sealed class ControlPlaneConfig
{
    public string Backend { get; set; } = "memory";
    public string? DatabaseUrl { get; set; }
    /// <summary>How often the head of the audit chain is written to it, in seconds.</summary>
    public long ReapIntervalS { get; set; } = 3600;

    /// <summary>How many seconds a row that has expired is kept.</summary>
    public long ReapRetentionS { get; set; } = 604_800;
}

/// <summary>What stays of the sessions of captured logins, and where; see docs/operations/recording-data-handling.md.</summary>
public sealed class SessionPersistenceConfig
{
    public bool PersistCapture { get; set; }

    /// <summary>For how many days a session that has ended can be read; 0 keeps none.</summary>
    public int PreviousKeepDays { get; set; } = TerminalDefaults.PreviousKeepDays;

    /// <summary>How many of the rows that have gone off above its last screen are kept with it.</summary>
    public int PreviousScrollbackLines { get; set; } = TerminalDefaults.PreviousScrollbackLines;

    /// <summary>The directory of the files, for the server's user alone.</summary>
    public string? StateDir { get; set; }
}

/// <summary>The tamper-evident log of audited actions; see docs/worm-audit.md.</summary>
public sealed class AuditConfig
{
    public bool ChainEnabled { get; set; }
    public string? ChainFile { get; set; }
}

public sealed class SecurityConfig
{
    public string Mode { get; set; } = "strict";
    public string? Csp { get; set; }
    public string? Hsts { get; set; }
    public string? XFrameOptions { get; set; }
    public string? XContentTypeOptions { get; set; }
    public string? ReferrerPolicy { get; set; }
    public string? PermissionsPolicy { get; set; }
    public bool DevModeAcknowledged { get; set; }
    public bool BlockPrivateConnectorTargets { get; set; }

    /// <summary>
    /// Whether <c>fetch</c>, <c>render</c> and <c>cast</c> of a <c>ushell</c> session reach the
    /// internet only. Off, they reach whatever the server does: switch it on in a cloud, where
    /// the metadata address hands out the server's own credentials.
    /// </summary>
    public bool UshellBlockPrivateAddresses { get; set; }

    public string DefaultSessionVisibility { get; set; } = "public";
    public EgressProxy? EgressProxyUrl { get; set; }
}

public sealed class TunnelConfig
{
    public int TokenTtlS { get; set; } = 3600;
    public bool CookieSecure { get; set; } = true;
    public string CookieSamesite { get; set; } = "lax";
    public bool IpBinding { get; set; }
}

/// <summary>Where connection profiles are kept (Python <c>ProfileStoreConfig</c>).</summary>
public sealed class ProfileStoreConfig
{
    public string Directory { get; set; } = ".uterm-profiles";
}

/// <summary>
/// Webhook egress policy.
/// </summary>
/// <remarks>
/// Defaults to refusing loopback destinations, matching the reference
/// (<c>config_schema.py:319</c>) and <c>WebhookManager.__init__</c>. The factory
/// used to hardcode the opposite, so a session webhook could be pointed at
/// <c>127.0.0.1</c> and reach anything else listening on the host.
/// </remarks>
public sealed class WebhooksConfig
{
    public bool AllowLoopbackDestinations { get; set; }
}

/// <summary>Governance section — external policy/authz webhooks (Go GovernanceConfig subset).</summary>
public sealed class GovernanceConfig
{
    public string OutputPolicy { get; set; } = "off";
    public string? OutputPolicyWebhookUrl { get; set; }
    public string? OutputPolicyWebhookSecret { get; set; }
    public double OutputPolicyWebhookTimeoutS { get; set; } = 2.0;
    public string? PolicyWebhookUrl { get; set; }
    public string? PolicyWebhookSecret { get; set; }
    public double PolicyWebhookTimeoutS { get; set; } = 2.0;
    public string? AuthzWebhookUrl { get; set; }
    public string? AuthzWebhookSecret { get; set; }
    public double AuthzWebhookTimeoutS { get; set; } = 2.0;
}

/// <summary>
/// Session definition from config or control plane — the port of
/// <c>config_schema_session.SessionDefinition</c> (and Go's
/// <c>serverconfig.SessionDefinition</c>), field for field.
///
/// Every field here is one an operator can write in a <c>[[sessions]]</c>
/// entry and that has an effect here; <see cref="SettingTable"/> has the others.
/// </summary>
public sealed class SessionDefinition
{
    /// <summary>What <see cref="Visibility"/> may be.</summary>
    public static readonly IReadOnlyList<string> Visibilities = ["public", "operator", "private"];

    /// <summary>
    /// The connectors whose commands work with the server's own rights: ushell fetches
    /// whatever address it is told. Nobody else has anything to do with such a session.
    /// </summary>
    public static readonly IReadOnlyList<string> AdminOnlyConnectorTypes = ["ushell"];

    /// <summary>
    /// The connectors that reach the machine of the server itself. Only an admin of the whole
    /// server makes or configures such a session; who may watch it, type there, restart or
    /// share it is as for any other.
    /// </summary>
    public static readonly IReadOnlyList<string> HostConnectorTypes = ["pty", "pty_capture"];

    /// <summary>Whether a session of this type is a connection to another server.</summary>
    internal static bool ConnectsElsewhere(string connectorType) => connectorType is "ssh" or "telnet" or "websocket";

    /// <summary>What <see cref="ConnectorType"/> may be.</summary>
    public static readonly IReadOnlyList<string> ConnectorTypes = ["pty", "pty_capture", "shell", "ssh", "telnet", "ushell", "websocket"];

    // External sessions are owned by a worker, never by a connector factory.
    internal static readonly IReadOnlyList<string> ServerConnectorTypes = ["external", .. ConnectorTypes];
    internal const string ExternalConfigError = "external sessions do not accept connector_config";

    internal string? NormalizeExternal()
    {
        if (ConnectorType != "external") return null;
        if (SessionId.Length is < 1 or > 64 || !char.IsAsciiLetterOrDigit(SessionId[0])
            || SessionId.Any(ch => !(char.IsAsciiLetterOrDigit(ch) || ch is '_' or '-')))
            return "invalid external session id";
        if (ConnectorConfig.Count != 0) return ExternalConfigError;
        AutoStart = false;
        InputMode = "hijack";
        return null;
    }

    public string SessionId { get; set; } = "";
    public string DisplayName { get; set; } = "";
    public string ConnectorType { get; set; } = "shell";
    public string Visibility { get; set; } = "public";
    public string? Owner { get; set; }

    /// <summary>
    /// Whose the session is: people of another tenant do not reach it, and its owner is
    /// somebody of this one. Without it, it belongs to no tenant.
    /// </summary>
    public string? TenantId { get; set; }

    public List<string> Tags { get; set; } = new();

    /// <summary>
    /// Connector-specific settings (<c>connector_config</c>). Any key the
    /// reference's model does not define collects in here rather than being
    /// refused — which is what defeats <c>extra="forbid"</c> for this section.
    /// </summary>
    public Dictionary<string, object?> ConnectorConfig { get; set; } = new();

    /// <summary>Whether a viewer may type. Reference default is <c>open</c>
    /// (config_schema_session.SessionDefinition.input_mode / Go InputMode).</summary>
    public string InputMode { get; set; } = "open";

    /// <summary>Whether the session is brought up at boot. Reference default is true.</summary>
    public bool AutoStart { get; set; } = true;

    /// <summary>Per-session recording override; null defers to
    /// <see cref="RecordingConfig.EnabledByDefault"/>, as the reference does.</summary>
    public bool? RecordingEnabled { get; set; }

    /// <summary>Whether the session is discarded once nobody holds it.</summary>
    public bool Ephemeral { get; set; }
    public bool Presence { get; set; }
    public long AutoTransferIdleS { get; set; } = 30;
    public string KeystrokeQueue { get; set; } = "display";
    public bool KeystrokeReplayConfirm { get; set; } = true;
}

public sealed class GraphicalTargetDefinition
{
    public string TargetId { get; set; } = "";
    public string TenantId { get; set; } = "";
    public string Protocol { get; set; } = "rfb";
    public string TargetAddress { get; set; } = "";
    public string Name { get; set; } = "";
    public bool Enabled { get; set; } = true;
    public int Width { get; set; } = 640;
    public int Height { get; set; } = 480;

    // Generic protocol-specific parameters (TOML [graphical_targets.config]).
    public Dictionary<string, object?> Config { get; set; } = new();
}

/// <summary>Top-level server configuration model matching server.toml shape.</summary>
public sealed class UtermServerConfig
{
    /// <summary>What the file asks for and this server does not do.</summary>
    internal IReadOnlyList<UnservedSetting> Unserved { get; set; } = [];

    public string Environment { get; set; } = "production";
    public ServerBindConfig Server { get; set; } = new();
    public AuthConfig Auth { get; set; } = new();
    public ControlPlaneConfig ControlPlane { get; set; } = new();
    public AuditConfig Audit { get; set; } = new();
    public PamConfig Pam { get; set; } = new();
    public SessionPersistenceConfig SessionPersistence { get; set; } = new();
    public UiConfig Ui { get; set; } = new();
    public RecordingConfig Recording { get; set; } = new();
    public ProfileStoreConfig Profiles { get; set; } = new();
    public SecurityConfig Security { get; set; } = new();
    public TunnelConfig Tunnel { get; set; } = new();
    public GovernanceConfig Governance { get; set; } = new();
    public WebhooksConfig Webhooks { get; set; } = new();
    public List<SessionDefinition> Sessions { get; set; } = new();
    public List<GraphicalTargetDefinition> GraphicalTargets { get; set; } = new();
    /// <summary>Permit dormant fan-out members at creation; send-time authz still applies.</summary>
    public bool FanoutAllowUnknownMembers { get; set; }
    /// <summary>Resume a browser whose hijack somebody else has by now, without the hijack.</summary>
    public bool AllowStaleOwnerRoleResume { get; set; }

    private double _browserRateLimitPerSec = 300;
    private double _restAcquireRateLimitPerSec = 5;
    private double _restSendRateLimitPerSec = 20;

    /// <summary>
    /// Ceiling for inbound browser WebSocket messages (tokens/sec, burst = one
    /// second of the same rate). Default is the reference's 300, so an unset
    /// deployment is unchanged.
    ///
    /// It shares <see cref="ValidateRateLimit"/> with the two REST keys because
    /// it shares a <see cref="TokenBucket"/>: same burst-equals-rate rule, so
    /// the same floor follows. It is in fact the most dangerous of the three in
    /// the reference — <c>RateLimiter.__init__</c> clamps the REST rates, but the
    /// browser rate reaches <c>TokenBucket</c> unclamped, so a configured
    /// <c>0</c> denied every browser message for the life of the process. An
    /// operator could brick their own deployment with a value that reads like
    /// "no limit", and nothing would say so — not at startup, not in a log, only
    /// in a terminal nobody can type into.
    /// </summary>
    public double BrowserRateLimitPerSec
    {
        get => _browserRateLimitPerSec;
        set => _browserRateLimitPerSec = ValidateRateLimit("browser_rate_limit_per_sec", value);
    }

    /// <summary>
    /// Ceiling for <c>POST /worker/{id}/hijack/acquire</c> (tokens/sec, burst =
    /// one second of the same rate), applied twice — once globally and once per
    /// calling client, so one client can never spend more than its own share.
    /// Guards the expensive, state-changing lease grab. Default is the hub's
    /// own built-in value, so an unset deployment is unchanged.
    /// </summary>
    public double RestAcquireRateLimitPerSec
    {
        get => _restAcquireRateLimitPerSec;
        set => _restAcquireRateLimitPerSec = ValidateRateLimit("rest_acquire_rate_limit_per_sec", value);
    }

    /// <summary>
    /// Ceiling shared by the hijack <c>send</c> <em>and</em> <c>step</c>
    /// endpoints — both are cheap keystroke-rate calls, which is why the budget
    /// is larger than acquire's. Same double application and burst rule.
    /// </summary>
    public double RestSendRateLimitPerSec
    {
        get => _restSendRateLimitPerSec;
        set => _restSendRateLimitPerSec = ValidateRateLimit("rest_send_rate_limit_per_sec", value);
    }

    /// <summary>
    /// Refuses any rate that would not behave as the operator wrote it — the
    /// port of <c>config_schema._validate_rate_limit</c>.
    ///
    /// Guards all three configured ceilings — the two REST hijack budgets and
    /// the browser one. They share a validator because they share a
    /// <see cref="TokenBucket"/>, so the same burst rule and therefore the same
    /// floor applies to each.
    ///
    /// A rate limit is trusted once configured, so every value that cannot be
    /// honoured verbatim is refused rather than reinterpreted.
    ///
    /// <em>Not finite.</em> <c>inf</c> passes every <c>&gt;=</c> bound, so
    /// accepting it would silently mean "no limit at all" — the same fail-open
    /// that makes a trusted limit worse than none. <c>-inf</c> and <c>NaN</c>
    /// go with it: none of the three is a rate anybody meant to write.
    ///
    /// <em>Below <see cref="TokenBucket.MinRatePerSec"/>.</em> <c>0</c> is
    /// ambiguous — read as "unlimited" it disables the limit, read as "refuse
    /// everything" it bricks the surface it guards, and nothing in the file says
    /// which the operator meant. The whole band under the floor is refused for
    /// the <em>second</em> of those reasons rather than for ambiguity: a token
    /// bucket's burst is one second of its rate, so a sub-1/s bucket never
    /// holds a whole token and denies every call forever. <c>0.5</c> is not
    /// "one call every two seconds", it is "never" — so it is refused exactly
    /// like <c>0</c>. Negatives go the same way, and the floor also keeps the
    /// limiter's own clamp from handing back a looser rate than was configured.
    ///
    /// Rates at or above the floor are a real policy and are kept.
    ///
    /// The bound is written <c>!(value &gt;= MIN)</c> rather than
    /// <c>value &lt; MIN</c> so a NaN — which compares false against everything
    /// — falls into the refusal instead of sliding past a <c>&lt;</c> test.
    /// The finiteness check above already catches NaN; this is the second line
    /// of defence that survives someone reordering or dropping it. Do not
    /// "simplify" it.
    ///
    /// Refusing lives on the property rather than in the TOML loader so every
    /// path that builds a config — file, CLI, embedding caller — is refused at
    /// startup. A server that boots with a nonsense limit and discovers it at
    /// first use is a server that ran unprotected in between.
    /// </summary>
    private static double ValidateRateLimit(string key, double value)
    {
        // Floor and value print as Python's repr, so the refusal reads as the
        // reference's does: nan, not NaN; 0.0, not 0; -1000000.0, not -1E+06.
        var floor = ConfigLoader.PyFloat(TokenBucket.MinRatePerSec);
        if (!double.IsFinite(value))
        {
            throw new ArgumentException(
                $"{key} must be a finite number >= {floor}, got: {ConfigLoader.PyFloat(value)}");
        }

        if (!(value >= TokenBucket.MinRatePerSec))
        {
            throw new ArgumentException($"{key} must be >= {floor}, got: {ConfigLoader.PyFloat(value)}");
        }

        return value;
    }

    public int MaxConnectionsPerPrincipal { get; set; } = 25;
    public int MaxWorkers { get; set; } = 10000;

    /// <summary><c>drop</c> a frame of a worker that nobody can use, or <c>reject</c> the worker for it.</summary>
    public string WorkerFrameOnInvalid { get; set; } = "drop";
    public string JoinScreenTimeout { get; set; } = "keep";

    public static UtermServerConfig Default()
    {
        var cfg = new UtermServerConfig
        {
            Environment = "production",
            Auth = new AuthConfig { Mode = "dev_token" },
            Sessions = [DefaultShellSession()],
        };
        cfg.Server.DerivePublicBaseUrl();
        return cfg;
    }

    /// <summary>
    /// The one session the default configuration ships — the first thing anyone
    /// who starts a server sees, so it is the same in every port: Python's
    /// <c>config_schema.UtermServerConfig.sessions</c> default and Go's
    /// <c>serverconfig.newDefaultShellSession</c>. Tag order is part of it.
    /// </summary>
    public static SessionDefinition DefaultShellSession() => new()
    {
        SessionId = "provide-shell",
        DisplayName = "ushell",
        ConnectorType = "shell",
        InputMode = "open",
        AutoStart = true,
        Tags = ["shell", "reference"],
        Visibility = "public",
        Owner = null,
    };
}

public sealed class PamConfig
{
    public string Mode { get; set; } = "notify";
    public bool AutoSession { get; set; }
    public string AutoSessionCommand { get; set; } = "/bin/bash";
    public string? NotifySocket { get; set; }
    public List<long>? RequirePeerUids { get; set; }
    public string? CaptureSocketDir { get; set; }
    public int CaptureSocketMode { get; set; } = TerminalDefaults.OwnerOnlyCaptureSocketMode;
    public string? RelayUrl { get; set; }
    public string? RelayToken { get; set; }
    public string? CaptureOwnerHookUrl { get; set; }
    public string? CaptureOwnerHookSecret { get; set; }
    public double CaptureOwnerHookTimeoutS { get; set; } = 1;
    public string CaptureOwner { get; set; } = "pam_user";
    public string? TenantId { get; set; }
}
