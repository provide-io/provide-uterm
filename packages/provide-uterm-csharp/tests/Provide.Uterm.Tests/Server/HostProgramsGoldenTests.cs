//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

using System.Text;
using System.Text.Json;
using Provide.Uterm.Server;
using Provide.Uterm.ServerAuth;
using Provide.Uterm.ServerConfig;
using Provide.Uterm.Tests.Coverage100;
using Provide.Uterm.Tunnel;
using static Provide.Uterm.Tests.SecurityCorpus;

namespace Provide.Uterm.Tests.Server;

/// <summary>
/// Only an admin of the server runs programs on it: who is answered what at every door, as the
/// reference answers. Not applicable: making a session of <c>pty_capture</c>, which this server does
/// not have; an admin of the server is told so, and everybody else that it is not theirs to do.
/// </summary>
public sealed class HostProgramsGoldenTests
{
    private const string Corpus = "hostprograms_golden.json";
    private const string Link = "the-control-link";

    private static Task<C100Server> StartAsync(bool engine) => C100Server.StartAsync(new()
    {
        Configure = config => config.Sessions =
        [
            .. Golden(Corpus, "configs").EnumerateObject().Select(kind => new SessionDefinition
            {
                SessionId = "their-" + kind.Name, ConnectorType = kind.Name, AutoStart = false, Owner = "alice", TenantId = "acme", Visibility = "public",
                ConnectorConfig = kind.Value.EnumerateObject().ToDictionary(one => one.Name, object? (one) => one.Value.GetString()),
            }),
        ],
        Deps = (cfg, hub) =>
        {
            var tunnels = new MemoryTunnelStore();
            foreach (var kind in Golden(Corpus, "kinds").EnumerateArray())
            {
                tunnels.PutToken("their-" + kind, new TokenRecord { ControlTokenHash = TunnelTokens.HashToken(Link), ExpiresAt = double.MaxValue });
            }

            return C100Server.Default(cfg, hub, tunnels: tunnels, authz: engine ? new AuthorizationService(new Yes()) : null);
        },
    });

    /// <summary>A policy engine to which everybody may do everything.</summary>
    private sealed class Yes : IAuthorizationProvider
    {
        public bool CanReadProfile(Principal p, ConnectionProfile profile) => true;
        public bool CanMutateProfile(Principal p, ConnectionProfile profile) => true;
        public StringSet CapabilitiesFor(Principal p) => StringSet.Of("everything");
        public bool HasCapability(Principal p, string capability) => true;
        public bool IsAdmin(Principal p) => true;
        public bool IsOwner(Principal p, SessionDefinition session) => true;
        public bool CanReadSession(Principal p, SessionDefinition session) => true;
        public bool CanReadRecording(Principal p, SessionDefinition session) => true;
        public bool CanCreateSession(Principal p) => true;
        public bool CanMutateSession(Principal p, SessionDefinition session, string action) => true;
        public string ResolveBrowserRole(Principal p, SessionDefinition session) => "admin";
    }

    private static HttpClient Client(C100Server server, JsonElement person, string session)
    {
        var http = new HttpClient(new HttpClientHandler { UseCookies = false }) { BaseAddress = new Uri(server.BaseUrl) };
        if (person.GetProperty("link").GetBoolean()) http.DefaultRequestHeaders.Add("cookie", $"uterm_tunnel_{session}={Link}");
        if (person.GetProperty("claims") is { ValueKind: JsonValueKind.Object } claims)
        {
            string? Claim(string name) => claims.TryGetProperty(name, out var one) ? one.GetString() : null;
            var token = server.TokenWith(
                Claim("sub")!, Claim("tenant_id"), [.. claims.GetProperty("roles").EnumerateArray().Select(one => one.GetString()!)],
                scopes: null, adminSessionScope: Claim("admin_session_scope") is null ? null : session);
            http.DefaultRequestHeaders.Add("Authorization", "Bearer " + token);
        }

        return http;
    }

    [Theory]
    [InlineData("answers")]
    [InlineData("engine_says_yes")]
    public async Task Every_door_answers_everybody_as_recorded(string answers)
    {
        Assert.Equal(SessionDefinition.HostConnectorTypes, Golden(Corpus, "host_types").EnumerateArray().Select(one => one.GetString()));
        var doors = Rows(Corpus, "doors", 18);
        var wrong = new List<string>();
        foreach (var (kind, config) in Golden(Corpus, "configs").EnumerateObject().Select(one => (one.Name, one.Value.GetRawText())))
        {
            foreach (var person in Golden(Corpus, "people").EnumerateObject())
            {
                await using var server = await StartAsync(engine: answers != "answers");
                using var http = Client(server, person.Value, "their-" + kind);
                foreach (var door in doors)
                {
                    var (method, path) = (Text(door, "method")!, Text(door, "path")!.Replace("{kind}", kind, StringComparison.Ordinal));
                    var body = door.GetProperty("body").GetRawText()
                        .Replace("\"{config}\"", config, StringComparison.Ordinal).Replace("{kind}", kind, StringComparison.Ordinal);
                    var (status, said) = await SendAsync(http, method, path, body == "null" ? null : body);
                    var expected = door.GetProperty(answers).GetProperty(kind).GetProperty(person.Name);
                    var (code, detail) = (expected.GetProperty("status").GetInt32(), Detail(expected));
                    if (code == 200 && kind == "pty_capture" && !path.Contains("their", StringComparison.Ordinal))
                    {
                        (code, detail) = (422, "connector_type must be one of ['pty', 'shell', 'ssh', 'telnet', 'ushell', 'websocket'], got: 'pty_capture'");
                    }

                    if (status != code || (detail is not null && detail != Detail(said)))
                    {
                        wrong.Add($"{person.Name}, {kind}: {method} {path} {body}: expected {code} {detail}, was {status} {(status == 200 ? "" : said)}");
                    }
                }
            }
        }

        Assert.True(wrong.Count == 0, $"{wrong.Count}\n{string.Join('\n', wrong)}");
    }
}
