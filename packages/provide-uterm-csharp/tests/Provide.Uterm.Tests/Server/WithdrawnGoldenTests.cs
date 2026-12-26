//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

using System.Net;
using System.Security.Cryptography;
using System.Text;
using System.Text.Json;
using Microsoft.IdentityModel.Tokens;
using Provide.Uterm.Hub;
using Provide.Uterm.Server;
using Provide.Uterm.ServerAuth;
using Provide.Uterm.ServerConfig;
using Provide.Uterm.Tunnel;
using static Provide.Uterm.Tests.SecurityCorpus;

namespace Provide.Uterm.Tests.Server;

/// <summary>
/// What becomes of whatever is open when a right is withdrawn, judged without a server. The
/// corpus is recorded by <c>gen_withdrawn_golden.py</c>, whose head says what its sections are;
/// the sections <c>leases</c> and <c>scenarios</c> are replayed by <see cref="WithdrawnServerGoldenTests"/>.
/// </summary>
public sealed class WithdrawnGoldenTests
{
    internal const string Corpus = "withdrawn_golden.json";
    private const double Now = 1_800_000_000;

    private static readonly Dictionary<string, End> Ends = new()
    {
        ["link"] = End.Link,
        ["changed"] = End.Changed,
        ["unanswered"] = End.Unanswered,
        ["signed out"] = End.SignedOut,
        ["tunnel"] = End.Tunnel,
    };

    [Fact]
    public void What_ends_says_why_in_the_same_words()
    {
        Assert.Equal(Visits.RecheckSeconds, Golden(Corpus, "every_s").GetDouble());
        foreach (var (name, end) in Ends)
        {
            var row = Golden(Corpus, "ends").GetProperty(name);
            Assert.Equal((row.GetProperty("code").GetInt32(), Text(row, "reason")), (end.Code, end.Reason));
            if (row.TryGetProperty("event", out var said)) Assert.Equal(Line(said), end.EventLine);
        }

        static string Line(JsonElement said) => "data: " + JsonSerializer.Serialize(said) + "\n\n";
    }

    [Fact]
    public void Without_an_answer_it_is_asked_again_for_five_minutes()
    {
        foreach (var row in Rows(Corpus, "patience", 6))
        {
            var clock = new ManualClock();
            var patience = new Patience(clock);
            foreach (var step in row.GetProperty("steps").EnumerateArray())
            {
                if (step.TryGetProperty("answered", out _))
                {
                    patience.Answered();
                    continue;
                }

                clock.SetMonotonic(step.GetProperty("at").GetDouble());
                Assert.Equal((Text(row, "name"), Number(step, "again_in_s")), (Text(row, "name"), patience.Pause()));
            }
        }
    }

    private static double? Number(JsonElement row, string key) =>
        row.GetProperty(key) is { ValueKind: JsonValueKind.Number } number ? number.GetDouble() : null;

    /// <summary>One session, its links and an API key, as somebody finds them who comes.</summary>
    private sealed class World
    {
        private readonly MemoryTunnelStore _tunnels = new();
        private readonly ApiKeyStore _keys = new();
        private readonly ApiKeyRecord _key;
        private readonly AuthorizationService _authz;
        private readonly ManualClock _clock = new(Now);
        private readonly SessionJudge _judge;
        private SessionDefinition? _session;

        internal World(string session, IAuthorizationProvider? provider = null)
        {
            var said = Golden("sessions").GetProperty(session);
            _session = new SessionDefinition
            {
                SessionId = "s1", Owner = Text(said, "owner")!, TenantId = Text(said, "tenant_id"), Visibility = Text(said, "visibility")!,
            };
            PutLinks("share", "control", Now + 60);
            (_, _key) = _keys.CreateForTenant("acme", "k", StringSet.Of("admin"));
            _key.ExpiresAt = Now + 60;
            _authz = provider is null ? new AuthorizationService() : new AuthorizationService(provider);
            _judge = new SessionJudge(_authz, _ => _session, (p, def) => _authz.RoleAtTerminal(p, def!), _tunnels, _keys, _clock);
        }

        private static readonly Dictionary<string, JsonElement> Sections = [];

        private static JsonElement Golden(string section)
        {
            lock (Sections)
            {
                return Sections.TryGetValue(section, out var read) ? read : Sections[section] = SecurityCorpus.Golden(Corpus, section);
            }
        }

        private void PutLinks(string share, string control, double until) => _tunnels.PutToken("s1", new TokenRecord
        {
            ShareTokenHash = TunnelTokens.HashToken(share), ControlTokenHash = TunnelTokens.HashToken(control), ExpiresAt = until,
        });

        internal static Principal LinkOf(string kind) => kind == "watch"
            ? new() { SubjectId = "share:s1:viewer", Roles = StringSet.Of("viewer"), Scopes = StringSet.Of("session.read"), TunnelShareRole = "viewer" }
            : new() { SubjectId = "share:s1:operator", Roles = StringSet.Of("admin"), Scopes = StringSet.Of("*"), AdminSessionScope = "s1", TunnelShareRole = "operator" };

        private Principal Who(string who)
        {
            var said = Golden("people").GetProperty(who);
            var subject = Text(said, "subject")!;
            return new Principal
            {
                SubjectId = subject == "apikey" ? "apikey:" + _key.KeyId : subject,
                TenantId = Text(said, "tenant"),
                Roles = StringSet.Of(Text(said, "role")!),
                Scopes = StringSet.Of("*"),
                Claims = said.TryGetProperty("iat", out var iat) ? new() { ["iat"] = iat.GetDouble() } : [],
                SignedInUntil = subject is "anonymous" or "apikey" ? null : Now + 60,
            };
        }

        internal async Task<Visit?> LetInAsync(Door door, string who, string? link)
        {
            // A server that asks for a sign-in knows nobody without a name.
            if (link is null && who == "nobody") return null;
            var principal = Who(who);
            if (link is not null) principal = principal.With(LinkOf(link));
            var grounds = new Grounds { Principal = principal, LinkToken = link is null ? "" : link == "watch" ? "share" : "control" };
            if (door == Door.Terminal)
            {
                var (role, onlyWatches) = _authz.RoleAtTerminal(principal, _session!);
                if (role is null) return null;
                grounds = grounds with { Role = role, OnlyWatches = onlyWatches };
            }
            else if (door == Door.Reader)
            {
                grounds = grounds with { OnlyWatches = !_authz.Reaches(principal, _session!) };
            }

            var visit = new Visit("s1", door) { Grounds = grounds };
            Assert.True(_judge.LetIn(visit));
            return await _judge.JudgeAsync(visit) is null ? visit : null;
        }

        internal Task<End?> JudgeAsync(Visit visit) => _judge.JudgeAsync(visit);

        internal void Change(string name, Visit visit)
        {
            var change = Golden("changes").GetProperty(name);
            string? Said(string key) => change.TryGetProperty(key, out var said) ? said.GetString() : null;
            if (Said("links") == "revoked") _tunnels.DeleteToken("s1");
            if (Said("links") == "rotated") PutLinks("a", "b", Now + 60);
            if (Said("links") == "expired") PutLinks("share", "control", Now);
            if (Said("api_key") == "revoked") _keys.Revoke(_key.KeyId);
            if (Said("api_key") == "expired") _key.ExpiresAt = Now;
            if (Said("sign_in") is not null && visit.Grounds.Principal is { SignedInUntil: not null } who)
            {
                visit.Grounds = visit.Grounds with
                {
                    Principal = new Principal
                    {
                        SubjectId = who.SubjectId, TenantId = who.TenantId, Roles = who.Roles, Scopes = who.Scopes, Claims = who.Claims, SignedInUntil = Now,
                    }.With(who.Link),
                };
            }

            if (Said("viewers") is not null) _authz.RevokeShareViewers("s1", Now);
            if (change.TryGetProperty("deleted", out _)) _session = null;
            if (!change.TryGetProperty("session", out var fields)) return;
            if (fields.TryGetProperty("visibility", out var visibility)) _session!.Visibility = visibility.GetString()!;
            if (fields.TryGetProperty("owner", out var owner)) _session!.Owner = owner.GetString()!;
            if (fields.TryGetProperty("tenant_id", out var tenant)) _session!.TenantId = tenant.GetString();
        }
    }

    private static string Opened(string session, Visit visit, string who, string? link) =>
        $"{session}, {visit.Door}, {who}, {link}, {visit.Grounds.Role}, {visit.Grounds.OnlyWatches}";

    private static string Opened(string session, JsonElement row) =>
        $"{session}, {DoorOf(row)}, {Text(row, "who")}, {Text(row, "link")}, "
        + $"{(row.TryGetProperty("role", out var role) ? role.GetString() : null)}, "
        + $"{(row.TryGetProperty("only_watch", out var only) ? only.GetBoolean() : null)}";

    private static Door DoorOf(JsonElement row) => Enum.Parse<Door>(Text(row, "door")!, ignoreCase: true);

    /// <summary>How it is said to have ended, or null if it stays.</summary>
    private static string? Said(End? end) => end is null ? null
        : $"{Ends.Single(known => known.Value.Reason == end.Reason).Key}, {end.Status}, {end.Detail}";

    private static string Said(JsonElement end) => $"{Text(end, "as")}, {end.GetProperty("status")}, {Text(end, "detail")}";

    [Fact]
    public async Task Who_is_let_in_and_as_what_is_as_recorded()
    {
        var sessions = Golden(Corpus, "sessions").EnumerateObject().Select(one => one.Name);
        var people = Golden(Corpus, "people").EnumerateObject().Select(one => one.Name).ToList();
        var opened = new List<string>();
        foreach (var session in sessions)
        {
            foreach (var door in new[] { Door.Terminal, Door.Console, Door.Reader, Door.Lease })
            {
                foreach (var who in people)
                {
                    foreach (var link in new[] { null, "watch", "drive" })
                    {
                        if (await new World(session).LetInAsync(door, who, link) is { } visit) opened.Add(Opened(session, visit, who, link));
                    }
                }
            }
        }

        Assert.Equal(Rows(Corpus, "opened", 400).Select(row => Opened(Text(row, "session")!, row)), opened);
    }

    [Fact]
    public async Task Whoever_has_less_left_has_to_go()
    {
        var opened = Rows(Corpus, "opened", 400);
        var wrong = new List<string>();
        foreach (var row in Rows(Corpus, "judged", 90))
        {
            var recorded = row.GetProperty("ended").EnumerateArray().ToDictionary(end => end.GetProperty("id").GetInt32(), Said);
            foreach (var one in opened.Where(one => Text(one, "session") == Text(row, "session")))
            {
                var world = new World(Text(row, "session")!);
                var visit = (await world.LetInAsync(DoorOf(one), Text(one, "who")!, Text(one, "link")))!;
                world.Change(Text(row, "change")!, visit);
                var end = Said(await world.JudgeAsync(visit));
                if (end != recorded.GetValueOrDefault(one.GetProperty("id").GetInt32())) wrong.Add($"{Text(row, "change")}: {one}: {end}");
            }
        }

        Assert.True(wrong.Count == 0, string.Join('\n', wrong.Take(4)));
    }

    /// <summary>A policy engine that says yes to everything until told otherwise.</summary>
    private sealed class Engine : HttpMessageHandler
    {
        internal JsonElement? Answers { get; set; }

        internal JsonElement Otherwise { get; set; }

        protected override async Task<HttpResponseMessage> SendAsync(HttpRequestMessage request, CancellationToken cancellationToken)
        {
            using var asked = JsonDocument.Parse(await request.Content!.ReadAsByteArrayAsync(cancellationToken));
            var answer = """{"allow": true, "role": "operator"}""";
            if (Answers is { } answers)
            {
                var said = answers.TryGetProperty(Text(asked.RootElement, "action")!, out var own) ? own : Otherwise;
                if (said.ValueKind == JsonValueKind.Null) throw new HttpRequestException("away");
                answer = said.GetRawText();
            }

            return new HttpResponseMessage(HttpStatusCode.OK) { Content = new StringContent(answer, Encoding.UTF8, "application/json") };
        }
    }

    [Fact]
    public async Task Without_an_answer_of_the_engine_nobody_has_said_no()
    {
        var wrong = new List<string>();
        foreach (var row in Rows(Corpus, "engine", 1080))
        {
            using var engine = new Engine();
            using var http = new HttpClient(engine);
            using var provider = new WebhookAuthorizationProvider("http://127.0.0.1/", "", httpClient: http);
            var world = new World("of the operators", provider);
            var open = row.GetProperty("open");
            var visit = await world.LetInAsync(DoorOf(open), Text(open, "who")!, Text(open, "link"));
            Assert.Equal(Opened("", open), Opened("", visit!, Text(open, "who")!, Text(open, "link")));
            world.Change(Text(row, "change")!, visit!);
            (engine.Answers, engine.Otherwise) = (row.GetProperty("answers"), row.GetProperty("otherwise"));
            string? end;
            try
            {
                end = Said(await world.JudgeAsync(visit!));
            }
            catch (NoAnswerException)
            {
                end = "no answer";
            }

            var recorded = row.GetProperty("end");
            var expected = recorded.ValueKind switch
            {
                JsonValueKind.Null => null,
                JsonValueKind.String => recorded.GetString(),
                _ => Said(recorded),
            };
            if (end != expected) wrong.Add($"{row}: {end}");
        }

        Assert.True(wrong.Count == 0, string.Join('\n', wrong.Take(4)));
    }

    [Fact]
    public async Task A_sign_in_is_over_when_its_token_is_taken_no_more()
    {
        const string key = "not-a-secret-only-for-this-corpus-xx"; // pragma: allowlist secret
        foreach (var row in Rows(Corpus, "sign_ins", 7))
        {
            var auth = new AuthConfig
            {
                Mode = "jwt", JwtPublicKeyPem = key, JwtAlgorithms = ["HS256"], JwtIssuer = "i", JwtAudience = "a",
                ClockSkewSeconds = row.GetProperty("clock_skew_seconds").GetInt32(),
            };
            var idp = new LocalIdentityProvider(auth, new ApiKeyStore()) { UtcNow = () => DateTime.UnixEpoch.AddSeconds(Now - 1) };
            // By hand, for the library would not write each of these numbers as it is.
            var signed = Encode("""{"alg": "HS256", "typ": "JWT"}""")
                + "." + Encode($$"""{"sub": "alice", "iss": "i", "aud": "a", "exp": {{row.GetProperty("exp").GetRawText()}}}""");
            signed += "." + Base64UrlEncoder.Encode(HMACSHA256.HashData(Encoding.UTF8.GetBytes(key), Encoding.UTF8.GetBytes(signed)));
            if (row.GetProperty("exp").GetDouble() >= long.MaxValue)
            {
                // The library reads no such number, so the token lets nobody in here.
                await Assert.ThrowsAsync<ArgumentException>(() => idp.PrincipalFromJwtTokenAsync(signed));
                continue;
            }

            var who = await idp.PrincipalFromJwtTokenAsync(signed);
            Assert.Equal((row.GetRawText(), Number(row, "good_until") ?? 1L << 53), (row.GetRawText(), who.SignedInUntil));
        }

        static string Encode(string json) => Base64UrlEncoder.Encode(json);
    }

    [Fact]
    public void Only_a_newer_sign_in_of_the_same_person_outlasts_one()
    {
        foreach (var row in Rows(Corpus, "newer_sign_ins", 12))
        {
            Assert.Equal((row.GetRawText(), row.GetProperty("carries").GetBoolean()), (row.GetRawText(), Of("newer").Outlasts(Of("before"))));

            Principal Of(string which)
            {
                var said = row.GetProperty(which);
                return new Principal
                {
                    SubjectId = Text(said, "subject")!,
                    TenantId = Text(said, "tenant"),
                    Claims = Text(said, "issuer") is { } issuer ? new() { ["iss"] = issuer } : [],
                    SignedInUntil = Number(said, "good_until"),
                };
            }
        }
    }

    private static TokenRecord TokensOf(JsonElement said) => new()
    {
        WorkerTokenHash = TunnelTokens.HashToken(Text(said, "worker")!),
        ExpiresAt = said.TryGetProperty("expires_in_s", out var ends) ? Now + ends.GetDouble() : double.PositiveInfinity,
        IssuedIp = said.TryGetProperty("issued_to", out var address) ? address.GetString() : null,
    };

    [Fact]
    public async Task An_agent_stays_until_the_token_of_its_tunnel_is_taken_back()
    {
        // Whoever comes with every worker's token has no visit at all, which
        // An_agent_with_every_workers_token_is_never_ended shows.
        foreach (var row in Rows(Corpus, "agents", 16).Where(row => Text(row, "came_with") == "tunnel"))
        {
            var (tunnels, tokens) = (new MemoryTunnelStore(), row.GetProperty("tokens"));
            if (tokens.ValueKind != JsonValueKind.Null) tunnels.PutToken("s1", TokensOf(tokens));
            var judge = new SessionJudge(new(), _ => null, (_, _) => default, tunnels, new(), new ManualClock(Now));
            var agent = new Visit("s1", Door.Agent) { Grounds = new() { AgentToken = "run" } };
            Assert.True(judge.LetIn(agent));
            Assert.False(judge.CutOff(agent));
            Assert.Equal(double.PositiveInfinity, judge.GoodForSeconds(agent));
            Assert.Equal((row.GetRawText(), Text(row, "as") is null ? null : End.Tunnel), (row.GetRawText(), await judge.JudgeAsync(agent)));
            Assert.Equal(
                (row.GetRawText(), row.GetProperty("let_in").GetBoolean()),
                (row.GetRawText(), tunnels.GetToken("s1") is { } live && UtermServer.IsTheTunnelsAgent("run", "192.0.2.7", live, Now)));
        }
    }

    [Fact]
    public void The_tokens_of_a_tunnel_are_kept_while_its_agent_is_there()
    {
        foreach (var row in Rows(Corpus, "forgotten", 15))
        {
            var tunnels = new MemoryTunnelStore();
            tunnels.PutToken("s1", new TokenRecord { ExpiresAt = Number(row, "expires_in_s") is { } ends ? Now + ends : double.PositiveInfinity });
            tunnels.ForgetEnded(Now, _ => Text(row, "agent") == "tunnel");
            Assert.Equal((row.GetRawText(), row.GetProperty("forgotten").GetBoolean()), (row.GetRawText(), tunnels.GetToken("s1") is null));
        }
    }
}
