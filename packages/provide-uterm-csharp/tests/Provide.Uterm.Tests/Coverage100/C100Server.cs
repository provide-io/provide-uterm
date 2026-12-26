//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

using System.Collections.Concurrent;
using System.IdentityModel.Tokens.Jwt;
using System.Net;
using System.Net.Sockets;
using System.Net.WebSockets;
using System.Security.Claims;
using System.Text;
using System.Text.Json;
using Microsoft.IdentityModel.Tokens;
using Provide.Uterm.Audit;
using Provide.Uterm.ControlPlane;
using Provide.Uterm.Hub;
using Provide.Uterm.Recording;
using Provide.Uterm.Server;
using Provide.Uterm.ServerAuth;
using Provide.Uterm.ServerConfig;
using Provide.Uterm.Tunnel;

namespace Provide.Uterm.Tests.Coverage100;

/// <summary>
/// A loopback <see cref="UtermServer"/> in dev-token mode for the Coverage100
/// suites, with tokens mintable for any subject/roles/tenant against the same
/// signing secret, and the optional dependencies the routes under test need.
/// </summary>
internal sealed class C100Server : IAsyncDisposable
{
    public const string Session = "demo";

    private C100Server(UtermServer server, TermHub hub, UtermServerConfig cfg, string baseUrl, ServerDeps deps)
    {
        Server = server;
        Hub = hub;
        Config = cfg;
        BaseUrl = baseUrl;
        Deps = deps;
    }

    // A socket nobody refers to any more is collected, and that closes it: to the
    // server the browser has gone, whenever the garbage collector happened to run.
    private readonly ConcurrentBag<ClientWebSocket> _browsers = [];

    public UtermServer Server { get; }
    public TermHub Hub { get; }
    public UtermServerConfig Config { get; }
    public string BaseUrl { get; }
    public ServerDeps Deps { get; }
    public string AdminToken => Token("admin", "admin");

    public sealed class Options
    {
        public Action<UtermServerConfig>? Configure { get; init; }
        public Func<UtermServerConfig, TermHub, ServerDeps>? Deps { get; init; }
        public IClock? Clock { get; init; }
        public Action<TermHubConfig>? Hub { get; init; }

        /// <summary>False to leave the app built but not started (CreateHandler starts it).</summary>
        public bool Start { get; init; } = true;
    }

    public static async Task<C100Server> StartAsync(Options? options = null)
    {
        options ??= new Options();
        var port = FreePort();
        var cfg = UtermServerConfig.Default();
        cfg.Server.Host = "127.0.0.1";
        cfg.Server.Port = port;
        cfg.Server.PublicBaseUrl = $"http://127.0.0.1:{port}";
        cfg.Auth.Mode = "dev_token";
        cfg.Auth.ApiKeysEnabled = true;
        cfg.Sessions.Add(new SessionDefinition
        {
            SessionId = Session,
            DisplayName = "Demo",
            ConnectorType = "shell",
            Visibility = "public",
            Owner = "admin",
        });
        options.Configure?.Invoke(cfg);
        var tokenPath = Path.Combine(Path.GetTempPath(), "c100-" + Guid.NewGuid().ToString("N"));
        DevIdp.Setup(cfg.Auth, new DevIdp.Options { TokenPath = tokenPath, Subject = "admin", Roles = new[] { "admin" } });
        File.Delete(tokenPath);

        var hubConfig = new TermHubConfig
        {
            Clock = options.Clock ?? new RealClock(),
            WorkerToken = cfg.Auth.WorkerBearerToken,
            RestAcquireRateLimitPerSec = 1000,
            RestSendRateLimitPerSec = 1000,
        };
        options.Hub?.Invoke(hubConfig);
        var hub = new TermHub(hubConfig);
        var deps = options.Deps?.Invoke(cfg, hub) ?? Default(cfg, hub);
        var server = new UtermServer(deps);
        server.Build(new[] { $"http://127.0.0.1:{port}" });
        if (options.Start)
        {
            await server.StartAsync();
        }

        return new C100Server(server, hub, cfg, $"http://127.0.0.1:{port}", deps);
    }

    public static ServerDeps Default(
        UtermServerConfig cfg, TermHub hub, ApiKeyStore? keys = null, IClock? clock = null, AuthorizationService? authz = null,
        IRecordingStore? recording = null, MemoryTunnelStore? tunnels = null, TimeSpan? recordingSweep = null,
        WebhookManager? webhooks = null, AuditTrail? audit = null, IEngine? controlPlane = null,
        Func<Task>? browserSetup = null)
    {
        keys ??= new ApiKeyStore();
        return new ServerDeps
        {
            Hub = hub,
            Auth = new LocalIdentityProvider(cfg.Auth, keys),
            Authz = authz ?? new AuthorizationService(),
            Clock = clock,
            Config = cfg,
            Registry = new InMemorySessionRegistry(cfg.Sessions),
            ApiKeys = keys,
            Profiles = new InMemoryProfileStore(),
            Version = "c100",
            Recording = recording,
            TunnelStore = tunnels,
            RecordingSweepInterval = recordingSweep,
            Webhooks = webhooks,
            Audit = audit ?? new AuditTrail(),
            ControlPlane = controlPlane ?? new MemoryEngine(),
            BrowserSetupHook = browserSetup,
        };
    }

    /// <summary>A JWT for <paramref name="subject"/> signed with this server's dev secret.</summary>
    public string Token(string subject, params string[] roles) => TokenFor(subject, null, roles);

    public string TokenFor(string subject, string? tenant, params string[] roles) =>
        TokenWith(subject, tenant, roles, scopes: null);

    /// <summary>As <see cref="TokenFor"/>, optionally narrowed to <paramref name="scopes"/> or to one session.</summary>
    public string TokenWith(string subject, string? tenant, string[] roles, string? scopes, string? adminSessionScope = null)
    {
        var auth = Config.Auth;
        var claims = new List<Claim> { new("sub", subject) };
        if (adminSessionScope is not null)
        {
            claims.Add(new Claim("admin_session_scope", adminSessionScope));
        }

        if (scopes is not null)
        {
            claims.Add(new Claim(auth.JwtScopesClaim, scopes));
        }

        claims.AddRange(roles.Select(r => new Claim(auth.JwtRolesClaim, r)));
        if (tenant is not null)
        {
            claims.Add(new Claim(auth.JWTTenantClaim, tenant));
        }

        var key = new SymmetricSecurityKey(Encoding.UTF8.GetBytes(auth.JwtPublicKeyPem!));
        var jwt = new JwtSecurityToken(
            issuer: auth.JwtIssuer,
            audience: auth.JwtAudience,
            claims: claims,
            notBefore: DateTime.UtcNow.AddMinutes(-1),
            expires: DateTime.UtcNow.AddHours(1),
            signingCredentials: new SigningCredentials(key, SecurityAlgorithms.HmacSha256));
        return new JwtSecurityTokenHandler().WriteToken(jwt);
    }

    public HttpClient Http(string? token = null)
    {
        var http = new HttpClient { BaseAddress = new Uri(BaseUrl) };
        if (token is not null)
        {
            http.DefaultRequestHeaders.Add("Authorization", "Bearer " + token);
        }

        return http;
    }

    /// <summary>A browser's socket on <paramref name="worker"/>, past the upgrade.</summary>
    /// <summary>
    /// A browser. One with <paramref name="smallWindow"/> has little sent to it that it does not read:
    /// by itself the system takes many megabytes for it, and more on one machine than on another.
    /// </summary>
    public async Task<ClientWebSocket> BrowserAsync(string? token, string worker = Session, bool smallWindow = false, string? cookie = null)
    {
        var ws = new ClientWebSocket();
        _browsers.Add(ws);
        if (token is not null) ws.Options.SetRequestHeader("Authorization", "Bearer " + token);
        if (cookie is not null) ws.Options.SetRequestHeader("Cookie", cookie);
        var uri = new Uri($"ws{BaseUrl[4..]}/ws/browser/{worker}/term");
        await ws.ConnectAsync(uri, smallWindow ? SmallWindow : null, CancellationToken.None);
        return ws;
    }

    private static readonly HttpMessageInvoker SmallWindow = new(new SocketsHttpHandler
    {
        ConnectCallback = async (to, given) =>
        {
            var socket = new Socket(SocketType.Stream, ProtocolType.Tcp) { NoDelay = true, ReceiveBufferSize = 1 << 14 };
            await socket.ConnectAsync(to.DnsEndPoint, given);
            return new NetworkStream(socket, ownsSocket: true);
        },
    });

    /// <summary>The next message a socket gets, or null once it is closed.</summary>
    public static async Task<string?> NextMessageAsync(WebSocket ws)
    {
        using var timeout = new CancellationTokenSource(TimeSpan.FromSeconds(10));
        using var message = new MemoryStream();
        var buffer = new byte[4096];
        WebSocketReceiveResult part;
        do
        {
            part = await ws.ReceiveAsync(buffer, timeout.Token);
            message.Write(buffer, 0, part.Count);
        }
        while (!part.EndOfMessage);
        return part.MessageType == WebSocketMessageType.Close ? null : Encoding.UTF8.GetString(message.ToArray());
    }

    public static StringContent Json(object body) =>
        new(JsonSerializer.Serialize(body), Encoding.UTF8, "application/json");

    public static async Task<JsonElement> ReadJsonAsync(HttpResponseMessage resp) =>
        JsonDocument.Parse(await resp.Content.ReadAsStringAsync()).RootElement.Clone();

    public async ValueTask DisposeAsync()
    {
        await Server.DisposeAsync();
        foreach (var browser in _browsers) browser.Dispose();
    }
}
