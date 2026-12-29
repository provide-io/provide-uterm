//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

using System.Net;
using System.Text;
using System.Text.Json;
using Provide.Uterm.Auth;
using Provide.Uterm.Bridge;
using Provide.Uterm.Client;
using Provide.Uterm.Defaults;
using Provide.Uterm.Server;
using Provide.Uterm.ServerConfig;
using Provide.Uterm.CtrlMsg;
using Provide.Uterm.DeckMux;

namespace Provide.Uterm.Tests;

public class ClientDefaultsAuthConfigTests
{
    private sealed class StubHandler : HttpMessageHandler
    {
        public Func<HttpRequestMessage, HttpResponseMessage> Responder { get; set; } =
            _ => new HttpResponseMessage(HttpStatusCode.OK)
            {
                Content = new StringContent("""{"ok":true}""", Encoding.UTF8, "application/json"),
            };

        public List<HttpRequestMessage> Requests { get; } = new();

        protected override Task<HttpResponseMessage> SendAsync(HttpRequestMessage request, CancellationToken cancellationToken)
        {
            Requests.Add(request);
            return Task.FromResult(Responder(request));
        }
    }

    [Fact]
    public async Task HijackClient_MethodSurface_WithMockHandler()
    {
        var handler = new StubHandler();
        using var http = new HttpClient(handler);
        using var client = new HijackClient("http://example.test", httpClient: http);

        Assert.Equal(HttpStatusCode.OK, (await client.HealthAsync()) is not null
            ? HttpStatusCode.OK
            : HttpStatusCode.BadRequest);

        await client.AcquireAsync("w1", "operator", 30);
        await client.HeartbeatAsync("w1", "h1", 30);
        await client.SendAsync("w1", "h1", "keys");
        await client.StepAsync("w1", "h1");
        await client.SnapshotAsync("w1", "h1", 100);
        await client.EventsAsync("w1", "h1", 0, 10);
        await client.SetInputModeAsync("w1", "open");
        await client.DisconnectWorkerAsync("w1");
        await client.ReleaseAsync("w1", "h1");

        // Session APIs
        await client.ListSessionsAsync();
        await client.GetSessionAsync("s1");
        await client.SessionSnapshot("s1");
        await client.SessionEvents("s1");
        await client.WatchSessionEvents("s1");
        await client.SetSessionMode("s1", "open");
        await client.ConnectSession("s1");
        await client.DisconnectSession("s1");
        await client.QuickConnect(new Dictionary<string, object?> { ["host"] = "x" });
        await client.Post("/api/custom", new Dictionary<string, object?> { ["a"] = 1 });

        // Aliases
        await client.Acquire("w1");
        await client.Acquire("w1", new Dictionary<string, object?> { ["owner"] = "admin", ["lease_s"] = 10 });
        await client.Heartbeat("w1", "h1");
        await client.Send("w1", "h1", "x");
        await client.Step("w1", "h1");
        await client.Release("w1", "h1");
        await client.Snapshot("w1", "h1");
        await client.Snapshot("w1");
        await client.Events("w1", "h1");
        await client.Events("w1");
        await client.SetInputMode("w1", "hijack");
        await client.DisconnectWorker("w1");
        await client.Health();
        await client.ListSessions();
        await client.GetSession("s1");

        Assert.True(handler.Requests.Count >= 20);

        using var bearer = HijackClient.WithBearer("http://example.test", "tok");
        using var bearer2 = HijackClient.CreateWithBearer("http://example.test", "tok");
        Assert.NotNull(bearer);
        Assert.NotNull(bearer2);
    }

    [Fact]
    public async Task HijackClient_ErrorsAndValidation()
    {
        var handler = new StubHandler
        {
            Responder = _ => new HttpResponseMessage(HttpStatusCode.BadRequest)
            {
                Content = new StringContent("""{"error":"nope"}""", Encoding.UTF8, "application/json"),
            },
        };
        using var http = new HttpClient(handler);
        using var client = new HijackClient("http://example.test", httpClient: http);
        var ex = await Assert.ThrowsAsync<ApiException>(() => client.HealthAsync());
        Assert.Equal(400, ex.StatusCode);

        await Assert.ThrowsAsync<ArgumentException>(() => client.AcquireAsync("../x"));
        await Assert.ThrowsAsync<ArgumentException>(() => client.AcquireAsync(""));
    }

    [Fact]
    public void Defaults_Constants()
    {
        Assert.Equal(2102, TerminalDefaults.TelnetPort);
        Assert.Equal(8780, TerminalDefaults.ServerPort);
        Assert.Equal("127.0.0.1", TerminalDefaults.ServerHost);
        Assert.Equal(8765, TerminalDefaults.ProxyPort);
        Assert.Contains(".uterm", TerminalDefaults.TokenFile(), StringComparison.Ordinal);
    }

    [Fact]
    public void Auth_Fingerprint_Of_A_Line_And_Of_Bytes()
    {
        // Minimal fake "ssh-ed25519 AAAA comment" line (invalid key body is fine for prefix path if b64 ok)
        var blob = Encoding.UTF8.GetBytes("ssh-ed25519 " + Convert.ToBase64String(Encoding.UTF8.GetBytes("key-bytes")) + " user@host");
        var fp = SshAuth.FingerprintFromOpenSshBlob(blob);
        Assert.StartsWith("SHA256:", fp, StringComparison.Ordinal);

        var raw = SshAuth.FingerprintFromOpenSshBlob(Encoding.UTF8.GetBytes("not-a-key-line"));
        Assert.StartsWith("SHA256:", raw, StringComparison.Ordinal);

        // A line that says it is a key and holds none.
        Assert.Throws<FormatException>(() => SshAuth.FingerprintFromOpenSshBlob("ssh-ed25519"u8.ToArray()));
    }

    // A key in wire format is binary, and starts with a zero length byte.
    [Fact]
    public void Auth_Fingerprint_Is_The_Same_For_Both_Forms_Of_A_Key()
    {
        byte[] wire = [0, 0, 0, 11, .. "ssh-ed25519"u8, 0, 0, 0, 4, 0x80, 0xc3, 0xff, 0xfe];
        var line = Encoding.ASCII.GetBytes("ssh-ed25519 " + Convert.ToBase64String(wire) + " user@host\n");
        Assert.Equal(SshAuth.FingerprintFromOpenSshBlob(line), SshAuth.FingerprintFromOpenSshBlob(wire));
    }

    /// <summary>The blobs of testdata/auth_golden.json: a fingerprint of each, or a refusal.</summary>
    [Fact]
    public void Auth_Fingerprint_Is_The_References()
    {
        using var golden = System.Text.Json.JsonDocument.Parse(File.ReadAllText(TestData.PathTo("auth_golden.json")));
        var blobs = golden.RootElement.GetProperty("blobs").EnumerateArray().Concat(golden.RootElement.GetProperty("bad_blobs").EnumerateArray()).ToList();
        Assert.True(blobs.Count >= 13);
        foreach (var row in blobs)
        {
            var blob = row.GetProperty("blob").EnumerateArray().Select(one => one.GetByte()).ToArray();
            var refused = Record.Exception(() => Assert.Equal(row.GetProperty("fingerprint").GetString(), SshAuth.FingerprintFromOpenSshBlob(blob)));
            Assert.Equal((row.GetProperty("name").GetString(), row.GetProperty("ok").GetBoolean()), (row.GetProperty("name").GetString(), refused is null));
        }
    }

    /// <summary>One Ed25519 key in 43 ends in a byte that reads as space. It is part of the key.</summary>
    [Theory]
    [InlineData('\t')]
    [InlineData('\n')]
    [InlineData('\v')]
    [InlineData('\f')]
    [InlineData('\r')]
    [InlineData(' ')]
    public void Auth_Fingerprint_Is_Of_Every_Byte_Of_A_Key_In_Wire_Format(char space)
    {
        byte[] wire = [0, 0, 0, 11, .. "ssh-ed25519"u8, 0, 0, 0, 32, .. Enumerable.Range(1, 31).Select(n => (byte)n), (byte)space];
        var line = Encoding.ASCII.GetBytes("ssh-ed25519 " + Convert.ToBase64String(wire));
        Assert.Equal(SshAuth.FingerprintFromWireKey(wire), SshAuth.FingerprintFromOpenSshBlob(wire));
        Assert.Equal(SshAuth.FingerprintFromWireKey(wire), SshAuth.FingerprintFromOpenSshBlob(line));
        byte[] shifted = [(byte)space, .. wire];
        Assert.Equal(SshAuth.FingerprintFromWireKey(shifted), SshAuth.FingerprintFromOpenSshBlob(shifted));
    }

    [Fact]
    public void ConfigLoader_Default_And_Toml()
    {
        var def = ConfigLoader.Load(null);
        Assert.Equal("dev_token", def.Auth.Mode);
        Assert.False(string.IsNullOrEmpty(def.Server.PublicBaseUrl));
        Assert.Equal("x-uterm-tenant", def.Auth.TenantHeader);
        Assert.Equal("uterm_tenant", def.Auth.TenantCookie);
        Assert.Equal("tenant_id", def.Auth.JWTTenantClaim);

        // The type alone does not distinguish the explicit existence check from
        // .NET's own FileNotFoundException on a bad read — both throw the same
        // type — so the message (which names the path) is what proves this is
        // the loader's own guard rather than an accidental fallthrough.
        var missing = Assert.Throws<FileNotFoundException>(() => ConfigLoader.Load("/no/such/server.toml"));
        Assert.Contains("/no/such/server.toml", missing.Message, StringComparison.Ordinal);

        var path = Path.Combine(Path.GetTempPath(), "sc-" + Guid.NewGuid().ToString("N") + ".toml");
        try
        {
            File.WriteAllText(path, """
                environment = "dev"
                browser_rate_limit_per_sec = 12.5
                max_workers = 50
                max_connections_per_principal = 3
                worker_frame_on_invalid = "reject"

                [server]
                host = "0.0.0.0"
                port = 9999
                title = "test"
                node_id = "n1"
                allowed_origins = ["http://a"]

                [auth]
                mode = "jwt"
                jwt_issuer = "iss"
                jwt_audience = "aud"
                tenant_header = "x-t"
                tenant_cookie = "tc"
                jwt_tenant_claim = "tenant"
                api_keys_enabled = true
                trusted_proxy_ips = ["127.0.0.1"]
                jwt_algorithms = ["HS256", "RS256"]

                [control_plane]
                backend = "memory"
                database_url = "sqlite://x"

                [security]
                mode = "strict"
                default_session_visibility = "private"

                [[sessions]]
                session_id = "demo"
                display_name = "Demo"
                connector_type = "shell"
                visibility = "public"
                owner = "me"
                """);
            var cfg = ConfigLoader.Load(path);
            Assert.Equal("dev", cfg.Environment);
            Assert.Equal(12.5, cfg.BrowserRateLimitPerSec);
            Assert.Equal(50, cfg.MaxWorkers);
            Assert.Equal(9999, cfg.Server.Port);
            Assert.Equal("jwt", cfg.Auth.Mode);
            Assert.Equal("x-t", cfg.Auth.TenantHeader);
            Assert.Equal("tc", cfg.Auth.TenantCookie);
            Assert.Equal("tenant", cfg.Auth.JWTTenantClaim);
            Assert.True(cfg.Auth.ApiKeysEnabled);
            Assert.Equal("memory", cfg.ControlPlane.Backend);
            Assert.Single(cfg.Sessions);
            Assert.Equal("demo", cfg.Sessions[0].SessionId);
        }
        finally
        {
            File.Delete(path);
        }
    }

    [Fact]
    public void Bridge_ProtocolContracts()
    {
        var (v, ok) = ProtocolContracts.NegotiateProtocolVersion(1, 1);
        Assert.True(ok);
        Assert.Equal(1, v);
        Assert.Equal(1, ProtocolContracts.Negotiate(1, 1));
        Assert.Throws<ProtocolMismatchException>(() => ProtocolContracts.Negotiate(9, 9));

        var (min, max) = ProtocolContracts.ParseClientRange(new Dictionary<string, object?>
        {
            ["protocol"] = new Dictionary<string, object?> { ["min"] = 1L, ["max"] = 1L },
        });
        Assert.Equal(1, min);
        Assert.Equal(1, max);

        var single = ProtocolContracts.ParseClientRange(new Dictionary<string, object?>
        {
            ["protocol_version"] = 1,
        });
        Assert.Equal((1, 1), single);

        var defaults = ProtocolContracts.ParseClientRange(new Dictionary<string, object?>());
        Assert.Equal((1, 1), defaults);
    }

    [Fact]
    public void CtrlMsg_Builders_BeyondIdentity()
    {
        Assert.Equal("session_token", Builders.MakeSessionToken("tok", 3)["type"]?.ToString());
        Assert.Equal(3, Convert.ToInt32(Builders.MakeSessionToken("tok", 3)["player_id"]));
        Assert.Throws<ArgumentException>(() => Builders.MakeSessionToken(""));

        Assert.Equal("resume", Builders.MakeResume("t", 1)["type"]?.ToString());
        Assert.Throws<ArgumentException>(() => Builders.MakeResume(""));

        Assert.Equal("resume_ok", Builders.MakeResumeOk()["type"]?.ToString());
        Assert.Equal("resume_failed", Builders.MakeResumeFailed("x", includeReason: true)["type"]?.ToString());
        Assert.Equal("x", Builders.MakeResumeFailed("x", includeReason: true)["reason"]?.ToString());
        Assert.False(Builders.MakeResumeFailed().ContainsKey("reason"));

        var links = Builders.MakeLinkPatterns(
        [
            new Dictionary<string, object?> { ["pattern"] = @"\w+", ["action"] = "cmd", ["id"] = "a" },
        ]);
        Assert.Equal("link_patterns", links["type"]?.ToString());
        Assert.Throws<ArgumentException>(() => Builders.MakeLinkPatterns(
        [
            new Dictionary<string, object?> { ["pattern"] = "x", ["action"] = "nope" },
        ]));
        Assert.Throws<ArgumentException>(() => Builders.MakeLinkPatterns(
        [
            new Dictionary<string, object?> { ["action"] = "cmd" },
        ]));

        var presence = Builders.MakePresenceUpdate("u1", new Dictionary<string, object?>
        {
            ["name"] = "Alice",
            ["skip"] = null,
        });
        Assert.Equal("Alice", presence["name"]?.ToString());
        Assert.False(presence.ContainsKey("skip"));
    }

    [Fact]
    public void ServerFactory_CreateFromConfig()
    {
        var cfg = UtermServerConfig.Default();
        cfg.Auth.Mode = "dev_token";
        var (server, token) = ServerFactory.CreateFromConfig(cfg, "test-ver");
        Assert.NotNull(server);
        Assert.False(string.IsNullOrEmpty(token));
    }
}
