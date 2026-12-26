//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

using System.Net.Sockets;
using System.Net.WebSockets;
using System.Text;
using System.Text.Json;
using Provide.Uterm.Audit;
using Provide.Uterm.ControlChannel;
using Provide.Uterm.Hub;
using Provide.Uterm.Server;
using Provide.Uterm.ServerAuth;
using Provide.Uterm.ServerConfig;
using Provide.Uterm.SshLogin;
using Provide.Uterm.Tests.Coverage100;
using static Provide.Uterm.Tests.SecurityCorpus;

namespace Provide.Uterm.Tests.SshLogin;

/// <summary>Replays testdata/gatewaylogin_golden.json: who gets in through an SSH gateway, and for how long.</summary>
public sealed class GatewayLoginGoldenTests
{
    private const string Corpus = "gatewaylogin_golden.json";

    private static List<GatewayConfig> GatewaysOf(JsonElement auth) =>
    [
        .. auth.GetProperty("gateways").EnumerateArray().Select(gateway => new GatewayConfig(
            Text(gateway, "id")!, Text(gateway, "public_key")!, gateway.TryGetProperty("allow_admin", out var allow) && allow.GetBoolean())),
    ];

    [Fact]
    public void A_server_starts_only_if_it_can_keep_its_promises()
    {
        foreach (var row in Rows(Corpus, "startup", 21))
        {
            var written = row.GetProperty("config");
            var config = new UtermServerConfig();
            config.Auth.Gateways = GatewaysOf(written.GetProperty("auth"));
            config.Server.Host = Text(written.GetProperty("server"), "host")!;
            if (written.GetProperty("server").TryGetProperty("public_base_url", out var url)) config.Server.PublicBaseUrl = url.GetString()!;
            config.Server.DerivePublicBaseUrl();
            if (row.GetProperty("moved").GetBoolean()) config.Server.AssumeListeningAddress();
            if (written.GetProperty("control_plane").TryGetProperty("backend", out var backend)) config.ControlPlane.Backend = backend.GetString()!;
            if (written.GetProperty("control_plane").TryGetProperty("database_url", out var database)) config.ControlPlane.DatabaseUrl = database.GetString();
            Assert.Equal((Text(row, "name"), Text(row, "error")), (Text(row, "name"), Record.Exception(() => GatewayLogins.Require(config))?.Message));
        }
    }

    [Fact]
    public void Only_a_person_who_signed_in_as_themselves_may_have_a_key()
    {
        foreach (var row in Rows(Corpus, "sign_ins", 13))
        {
            var said = row.GetProperty("principal");
            var link = Text(said, "link");
            var principal = new Principal
            {
                SubjectId = Text(said, "subject_id")!,
                Scopes = new StringSet(said.GetProperty("scopes").EnumerateArray().Select(scope => scope.GetString()!)),
                TunnelShareRole = said.GetProperty("tunnel_share").GetBoolean() ? "viewer" : null,
                AdminSessionScope = Text(said, "admin_session_scope"),
            };
            if (link is not null) principal = principal.With(new Principal { SubjectId = link });
            Assert.Equal((Text(row, "name"), row.GetProperty("ordinary").GetBoolean()), (Text(row, "name"), SshKeys.IsOrdinarySignIn(principal)));
        }
    }

    public static TheoryData<string> Scenarios => [.. Rows(Corpus, "scenarios", 12).Select(row => Text(row, "name")!)];

    [Theory]
    [MemberData(nameof(Scenarios))]
    public async Task Steps_are_answered_as_the_reference_answers_them(string name)
    {
        var scenario = Rows(Corpus, "scenarios", 12).Single(row => Text(row, "name") == name);
        await using var at = await World.StartAsync(scenario);
        foreach (var step in scenario.GetProperty("steps").EnumerateArray()) await at.StepAsync(step);
    }

    /// <summary>One server, the people who ask it, and what it wrote down.</summary>
    private sealed class World : IAsyncDisposable
    {
        private readonly ManualClock _clock;
        private readonly Dictionary<string, ClientWebSocket> _kept = [];
        private readonly List<IReadOnlyDictionary<string, object?>> _audited = [];
        private readonly HttpClient _http;

        private World(C100Server server, ManualClock clock)
        {
            (Server, _clock) = (server, clock);
            _http = new HttpClient(new SocketsHttpHandler { UseCookies = false }) { BaseAddress = new Uri(server.BaseUrl) };
        }

        private C100Server Server { get; }

        internal static async Task<World> StartAsync(JsonElement scenario)
        {
            World? world = null;
            var clock = new ManualClock(scenario.GetProperty("started_at").GetDouble());
            var audit = new AuditTrail { OnAction = fields => world?.Write(fields) };
            var server = await C100Server.StartAsync(new()
            {
                Clock = clock,
                Configure = config =>
                {
                    config.Sessions =
                    [
                        .. scenario.GetProperty("sessions").EnumerateArray().Select(session => new SessionDefinition
                        {
                            SessionId = Text(session, "session_id")!,
                            DisplayName = Text(session, "display_name")!,
                            Visibility = Text(session, "visibility")!,
                            Owner = session.TryGetProperty("owner", out var owner) ? owner.GetString() : null,
                            TenantId = Text(session, "tenant_id"),
                            ConnectorType = "shell",
                            AutoStart = false,
                        }),
                    ];
                    config.Server.PublicBaseUrl = "https://uterm.example.com";
                    config.Auth.Gateways = GatewaysOf(scenario.GetProperty("auth"));
                    config.Auth.SshKeyMaxIdleDays = scenario.GetProperty("auth").GetProperty("ssh_key_max_idle_days").GetInt32();
                },
                Deps = (config, hub) =>
                {
                    (config.Auth.Mode, config.Auth.HeaderModeAcknowledged) = ("header", true);
                    return C100Server.Default(config, hub, clock: clock, audit: audit);
                },
            });
            return world = new World(server, clock);
        }

        private void Write(IReadOnlyDictionary<string, object?> fields)
        {
            // Of a key the reference does not say that it has nothing to do with a session.
            var left = ((string)fields["action"]!).Split('.')[0] switch
            {
                "gateway" => new[] { "source_ip" },
                "ssh_key" => ["source_ip", "session_tenant_id"],
                _ => null,
            };
            if (left is null) return;
            lock (_audited) _audited.Add(fields.Where(field => !left.Contains(field.Key)).ToDictionary());
        }

        internal async Task StepAsync(JsonElement step)
        {
            lock (_audited) _audited.Clear();
            _clock.SetWall(step.GetProperty("at").GetDouble());
            object? answer = null;
            if (step.TryGetProperty("method", out var method)) answer = method.GetString() == "WS" ? await OpenAsync(step) : await AskAsync(step);
            if (step.TryGetProperty("says", out var says)) answer = await SayAsync(_kept[Text(step, "socket")!], says);
            if (step.TryGetProperty("answer", out var expected)) Same(step, expected, answer);
            if (Server.Server.Gateways is { } gateways) await gateways.LookAsync();
            foreach (var closed in step.GetProperty("closed").EnumerateArray())
            {
                Assert.True(_kept.Remove(Text(closed, "socket")!, out var socket), step.GetRawText());
                while (await NextAsync(socket) is not null)
                {
                    // What was said before.
                }

                Assert.Equal((closed.GetProperty("code").GetInt32(), Text(closed, "reason")), ((int)socket.CloseStatus!, socket.CloseStatusDescription));
            }

            using var limit = new CancellationTokenSource(TimeSpan.FromSeconds(20));
            while (Server.Server.OpenVisits.All.Count != _kept.Count) await Task.Delay(2, limit.Token);
            // The log shows a part of each fingerprint, the chain the whole (AuditTrailTests).
            using var shown = JsonDocument.Parse(AuditTrail.LegibleFingerprints(step.GetProperty("audit").GetRawText()));
            lock (_audited) Same(step, shown.RootElement, _audited);
        }

        private static void Same(JsonElement step, JsonElement expected, object? given)
        {
            var got = JsonSerializer.SerializeToElement(given);
            Assert.True(JsonElement.DeepEquals(expected, got), $"{Text(step, "what")}\n{JsonSerializer.Serialize(expected)}\n{got.GetRawText()}");
        }

        private static IEnumerable<(string Name, string Value)> HeadersOf(JsonElement step)
        {
            if (step.TryGetProperty("authorization", out var passes))
            {
                foreach (var pass in passes.EnumerateArray()) yield return ("Authorization", pass.GetString()!);
            }

            if (step.TryGetProperty("person", out var who))
            {
                yield return ("X-Uterm-Principal", Text(who, "subject")!);
                yield return ("X-Uterm-Role", Text(who, "role")!);
                if (Text(who, "tenant") is { } tenant) yield return ("X-Uterm-Tenant", tenant);
            }

            if (!step.TryGetProperty("others", out var others)) yield break;
            foreach (var other in others.EnumerateObject()) yield return (other.Name, other.Value.GetString()!);
        }

        /// <summary>By hand, for a client of the framework joins two headers of one name.</summary>
        private async Task<object> AskAsync(JsonElement step)
        {
            var body = step.TryGetProperty("body", out var sent) ? sent.GetRawText() : null;
            if (step.TryGetProperty("authorization", out var passes) && passes.GetArrayLength() > 1)
            {
                using var tcp = new TcpClient();
                await tcp.ConnectAsync(_http.BaseAddress!.Host, _http.BaseAddress.Port);
                var head = string.Concat(HeadersOf(step).Select(header => $"{header.Name}: {header.Value}\r\n"));
                await tcp.GetStream().WriteAsync(Encoding.ASCII.GetBytes($"{Text(step, "method")} {Text(step, "path")} HTTP/1.0\r\n{head}\r\n"));
                var answer = (await new StreamReader(tcp.GetStream()).ReadToEndAsync()).Split("\r\n\r\n", 2);
                return new { status = int.Parse(answer[0].Split(' ')[1]), body = JsonDocument.Parse(answer[1]).RootElement };
            }

            using var request = new HttpRequestMessage(new HttpMethod(Text(step, "method")!), new Uri(Text(step, "path")!, UriKind.Relative));
            foreach (var (name, value) in HeadersOf(step)) Assert.True(request.Headers.TryAddWithoutValidation(name, value));
            if (body is not null) request.Content = new StringContent(body, Encoding.UTF8, "application/json");
            using var answered = await _http.SendAsync(request);
            return new { status = (int)answered.StatusCode, body = await C100Server.ReadJsonAsync(answered) };
        }

        private async Task<object> OpenAsync(JsonElement step)
        {
            var socket = new ClientWebSocket();
            socket.Options.CollectHttpResponseDetails = true;
            foreach (var (name, value) in HeadersOf(step)) socket.Options.SetRequestHeader(name, value);
            try
            {
                await socket.ConnectAsync(new Uri($"ws{Server.BaseUrl[4..]}{Text(step, "path")}"), CancellationToken.None);
            }
            catch (WebSocketException)
            {
                return new { refused = (int)socket.HttpStatusCode };
            }

            var first = await NextAsync(socket);
            if (first is null) return new { code = (int)socket.CloseStatus!, reason = socket.CloseStatusDescription };
            var hello = Controls(first).First();
            if (step.TryGetProperty("keep", out var keep)) _kept[keep.GetString()!] = socket;
            else await socket.CloseAsync(WebSocketCloseStatus.NormalClosure, null, CancellationToken.None);
            return new { role = (string)hello["role"]! };
        }

        private static async Task<object> SayAsync(ClientWebSocket socket, JsonElement frame)
        {
            var said = frame.EnumerateObject().ToDictionary(field => field.Name, field => (object?)field.Value.GetString());
            await socket.SendAsync(
                Encoding.UTF8.GetBytes(ControlChannelCodec.EncodeControlFrame(said)), WebSocketMessageType.Text, true, CancellationToken.None);
            while (true)
            {
                if (Controls((await NextAsync(socket))!).FirstOrDefault(control => (string)control["type"]! == "error") is { } error) return error;
            }
        }

        private static IEnumerable<Dictionary<string, object?>> Controls(string message) =>
            new ControlFrameDecoder().Feed(message).OfType<ControlChunk>().Select(chunk => chunk.Control);

        private static Task<string?> NextAsync(ClientWebSocket socket) => C100Server.NextMessageAsync(socket);

        public async ValueTask DisposeAsync()
        {
            foreach (var socket in _kept.Values) socket.Dispose();
            _http.Dispose();
            await Server.DisposeAsync();
        }
    }
}
